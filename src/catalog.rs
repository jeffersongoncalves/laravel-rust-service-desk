//! Service catalog: categories, services, form fields, requests and approvals.

use laravel::db::{Builder, Json};
use laravel::model::{create, update};
use laravel::str::Str;
use laravel::time::Timestamp;
use serde_json::{Value, json};

use crate::events::{self, emit};
use crate::models::{
    Service, ServiceCategory, ServiceFormField, ServiceRequest, ServiceRequestApproval, SlaPolicy,
    Ticket,
};
use crate::tickets::{invalid, log_system};
use crate::{
    Actor, ApprovalStatus, FormFieldType, HistoryAction, NewTicket, ServiceRequestStatus,
    TicketPriority, Visibility, settings,
};

impl ServiceCategory {
    /// Create a catalog category; the slug comes from the name.
    ///
    /// # Errors
    ///
    /// Fails when the slug is taken.
    pub async fn make(
        name: &str,
        parent_id: Option<i64>,
        visibility: Visibility,
    ) -> laravel::Result<Self> {
        create!(ServiceCategory {
            parent_id,
            name: name.to_owned(),
            slug: name.slug(),
            description: None,
            icon: None,
            visibility: visibility.as_str().to_owned(),
        })
        .await
    }

    /// Active categories visible as `visibility` (public also shows to internal), by `sort_order`.
    pub fn visible(internal: bool) -> Builder<Self> {
        let query = Self::query().filter(Self::is_active.eq(true));
        let query = if internal {
            query.filter(Self::visibility.ne(Visibility::Draft.as_str()))
        } else {
            query.filter(Self::visibility.eq(Visibility::Public.as_str()))
        };
        query.order_by(Self::sort_order.asc())
    }

    /// Active services in this category, by `sort_order`.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn services(&self) -> laravel::Result<Vec<Service>> {
        Service::query()
            .filter(Service::category_id.eq(self.id) & Service::is_active.eq(true))
            .order_by(Service::sort_order.asc())
            .get()
            .await
    }
}

/// What a new service needs. Start with [`NewService::new`] and set the rest.
#[derive(Debug, Clone)]
pub struct NewService {
    pub category_id: i64,
    pub name: String,
    pub description: Option<String>,
    /// The department that gets the request's ticket.
    pub department_id: Option<i64>,
    /// Use this SLA policy on the request's ticket instead of the matching one.
    pub sla_policy_id: Option<i64>,
    pub requires_approval: bool,
    pub default_priority: TicketPriority,
    pub expected_duration_minutes: Option<i32>,
    pub visibility: Visibility,
}

impl NewService {
    #[must_use]
    pub fn new(category_id: i64, name: impl Into<String>) -> Self {
        Self {
            category_id,
            name: name.into(),
            description: None,
            department_id: None,
            sla_policy_id: None,
            requires_approval: false,
            default_priority: TicketPriority::Medium,
            expected_duration_minutes: None,
            visibility: Visibility::Public,
        }
    }
}

/// A form field to add with [`Service::add_field`].
#[derive(Debug, Clone)]
pub struct NewFormField {
    pub name: String,
    pub label: String,
    pub field_type: FormFieldType,
    pub is_required: bool,
    /// Allowed values for select / radio / checkbox.
    pub options: Vec<String>,
    pub placeholder: Option<String>,
    pub help_text: Option<String>,
    pub default_value: Option<String>,
}

impl NewFormField {
    #[must_use]
    pub fn new(
        name: impl Into<String>,
        label: impl Into<String>,
        field_type: FormFieldType,
    ) -> Self {
        Self {
            name: name.into(),
            label: label.into(),
            field_type,
            is_required: false,
            options: Vec::new(),
            placeholder: None,
            help_text: None,
            default_value: None,
        }
    }

    #[must_use]
    pub fn required(mut self) -> Self {
        self.is_required = true;
        self
    }

    #[must_use]
    pub fn options<S: Into<String>>(mut self, options: impl IntoIterator<Item = S>) -> Self {
        self.options = options.into_iter().map(Into::into).collect();
        self
    }
}

impl Service {
    /// Create a service; the slug comes from the name.
    ///
    /// # Errors
    ///
    /// Fails when the slug is taken or the category doesn't exist.
    pub async fn make(new: NewService) -> laravel::Result<Self> {
        create!(Service {
            category_id: new.category_id,
            sla_policy_id: new.sla_policy_id,
            department_id: new.department_id,
            slug: new.name.slug(),
            name: new.name,
            description: new.description,
            long_description: None,
            icon: None,
            requires_approval: new.requires_approval,
            default_priority: new.default_priority.as_str().to_owned(),
            expected_duration_minutes: new.expected_duration_minutes,
            visibility: new.visibility.as_str().to_owned(),
            metadata: None,
        })
        .await
    }

    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn find_by_slug(slug: &str) -> laravel::Result<Option<Self>> {
        Self::query().filter(Self::slug.eq(slug)).first().await
    }

    /// Append a field to the request form.
    ///
    /// # Errors
    ///
    /// Fails when the insert fails.
    pub async fn add_field(&self, field: NewFormField) -> laravel::Result<ServiceFormField> {
        let position = ServiceFormField::query()
            .filter(ServiceFormField::service_id.eq(self.id))
            .count()
            .await?;
        let mut row = create!(ServiceFormField {
            service_id: self.id,
            name: field.name,
            label: field.label,
            field_type: field.field_type.as_str().to_owned(),
            is_required: field.is_required,
            options: (!field.options.is_empty()).then(|| Json(json!(field.options))),
            placeholder: field.placeholder,
            help_text: field.help_text,
            default_value: field.default_value,
        })
        .await?;
        update!(row {
            sort_order: i32::try_from(position).unwrap_or(i32::MAX),
        })
        .await?;
        Ok(row)
    }

    /// Form fields by `sort_order`.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn fields(&self) -> laravel::Result<Vec<ServiceFormField>> {
        ServiceFormField::query()
            .filter(ServiceFormField::service_id.eq(self.id))
            .order_by(ServiceFormField::sort_order.asc())
            .order_by(ServiceFormField::id.asc())
            .get()
            .await
    }

    /// Set `sort_order` from the position of each field id in `ordered_ids`.
    ///
    /// # Errors
    ///
    /// Fails when a write fails.
    pub async fn reorder_fields(&self, ordered_ids: &[i64]) -> laravel::Result<()> {
        for mut field in self.fields().await? {
            if let Some(position) = ordered_ids.iter().position(|&id| id == field.id) {
                update!(field {
                    sort_order: i32::try_from(position).unwrap_or(i32::MAX),
                })
                .await?;
            }
        }
        Ok(())
    }

    /// Check `form_data` against the form: required fields present, choices among the options,
    /// numbers, emails and URLs well formed. Unknown keys are kept as they are.
    ///
    /// # Errors
    ///
    /// `422` naming every invalid field.
    pub async fn validate(&self, form_data: &Value) -> laravel::Result<()> {
        let mut problems = Vec::new();
        for field in self.fields().await? {
            let value = form_data.get(&field.name).filter(|v| !is_blank(v));
            let Some(value) = value else {
                if field.is_required {
                    problems.push(format!("{} is required", field.label));
                }
                continue;
            };
            let text = match value {
                Value::String(text) => text.clone(),
                other => other.to_string(),
            };
            let options: Vec<String> = field
                .options
                .as_ref()
                .and_then(|o| o.0.as_array().cloned())
                .unwrap_or_default()
                .into_iter()
                .filter_map(|o| o.as_str().map(str::to_owned))
                .collect();
            let ok = match field.field_type.parse().unwrap_or(FormFieldType::Text) {
                FormFieldType::Select | FormFieldType::Radio if !options.is_empty() => {
                    options.contains(&text)
                }
                FormFieldType::Checkbox if !options.is_empty() => value.as_array().map_or_else(
                    || options.contains(&text),
                    |items| {
                        items
                            .iter()
                            .all(|i| i.as_str().is_some_and(|s| options.iter().any(|o| o == s)))
                    },
                ),
                FormFieldType::Number => text.trim().parse::<f64>().is_ok(),
                FormFieldType::Email => text.split_once('@').is_some_and(|(user, host)| {
                    !user.is_empty() && host.contains('.') && !text.contains(char::is_whitespace)
                }),
                FormFieldType::Url => text.starts_with("https://") || text.starts_with("http://"),
                _ => true,
            };
            if !ok {
                problems.push(format!("{} is invalid", field.label));
            }
        }
        if problems.is_empty() {
            Ok(())
        } else {
            Err(invalid(format!("{}.", problems.join(", "))))
        }
    }
}

fn is_blank(value: &Value) -> bool {
    match value {
        Value::Null => true,
        Value::String(text) => text.trim().is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

impl ServiceRequest {
    /// Request `service` for `requester`. Validates the form, creates the request (`pending`),
    /// opens its ticket (`SERVICE_DESK_CATALOG_AUTO_TICKET`, default on; source
    /// `service_request`, the service's SLA policy when set) and, when the service requires
    /// approval, a first pending approval step.
    ///
    /// # Errors
    ///
    /// `422` for invalid form data or a ticket-creating service without a department; fails when
    /// a write or listener fails.
    pub async fn submit(
        service: &Service,
        requester: &Actor,
        form_data: Value,
        notes: Option<&str>,
    ) -> laravel::Result<Self> {
        if !service.is_active {
            return Err(invalid(format!(
                "Service `{}` isn't available.",
                service.name
            )));
        }
        service.validate(&form_data).await?;
        let auto_ticket = settings().catalog_auto_ticket;
        let department_id = match (auto_ticket, service.department_id) {
            (true, None) => {
                return Err(invalid(format!(
                    "Service `{}` has no department for its ticket.",
                    service.name
                )));
            }
            (_, department) => department,
        };
        let mut request = create!(ServiceRequest {
            uuid: laravel::str::uuid().to_string(),
            service_id: service.id,
            ticket_id: None,
            requester_type: requester.kind.clone(),
            requester_id: requester.id.clone(),
            form_data: Json(form_data),
            status: ServiceRequestStatus::Pending.as_str().to_owned(),
            notes: notes.map(str::to_owned),
            metadata: None,
        })
        .await?;

        if let (true, Some(department_id)) = (auto_ticket, department_id) {
            let description = notes
                .map(str::to_owned)
                .or_else(|| service.description.clone())
                .unwrap_or_else(|| service.name.clone());
            let mut new = NewTicket::new(department_id, service.name.clone(), description);
            new.priority = service.default_priority.parse().ok();
            new.source = Some("service_request".into());
            new.metadata = Some(json!({ "service_request": request.uuid }));
            let mut ticket = Ticket::open(requester, new).await?;
            if let Some(policy_id) = service.sla_policy_id
                && let Some(policy) = SlaPolicy::find(policy_id).await?
            {
                ticket.apply_sla(Some(policy)).await?;
            }
            request.link_ticket(&ticket).await?;
        }

        if service.requires_approval {
            request.add_approval_step(1).await?;
        }
        emit(events::ServiceRequestCreated {
            request: request.clone(),
        })
        .await?;
        Ok(request)
    }

    #[must_use]
    pub fn current_status(&self) -> ServiceRequestStatus {
        self.status.parse().unwrap_or(ServiceRequestStatus::Pending)
    }

    /// Link (or re-link) the request to `ticket`, logged on the ticket.
    ///
    /// # Errors
    ///
    /// Fails when a write fails.
    pub async fn link_ticket(&mut self, ticket: &Ticket) -> laravel::Result<()> {
        update!(self {
            ticket_id: Some(ticket.id),
        })
        .await?;
        log_system(
            ticket.id,
            HistoryAction::ServiceRequestLinked,
            format!("Service request {} linked.", self.uuid),
        )
        .await
    }

    /// The request's ticket, if any.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn ticket(&self) -> laravel::Result<Option<Ticket>> {
        match self.ticket_id {
            Some(id) => Ticket::find(id).await,
            None => Ok(None),
        }
    }

    /// Add a pending approval step; [`ApprovalRequested`](events::ApprovalRequested) fires for the
    /// first pending step only.
    ///
    /// # Errors
    ///
    /// Fails when a write or listener fails.
    pub async fn add_approval_step(
        &self,
        step_order: i32,
    ) -> laravel::Result<ServiceRequestApproval> {
        let approval = create!(ServiceRequestApproval {
            service_request_id: self.id,
            approver_type: None,
            approver_id: None,
            status: ApprovalStatus::Pending.as_str().to_owned(),
            comment: None,
            step_order,
            decided_at: None,
        })
        .await?;
        if self
            .next_pending_approval()
            .await?
            .is_some_and(|next| next.id == approval.id)
        {
            emit(events::ApprovalRequested {
                approval: approval.clone(),
            })
            .await?;
        }
        Ok(approval)
    }

    /// Steps, by `step_order`.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn approvals(&self) -> laravel::Result<Vec<ServiceRequestApproval>> {
        ServiceRequestApproval::query()
            .filter(ServiceRequestApproval::service_request_id.eq(self.id))
            .order_by(ServiceRequestApproval::step_order.asc())
            .order_by(ServiceRequestApproval::id.asc())
            .get()
            .await
    }

    /// The lowest pending step.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn next_pending_approval(&self) -> laravel::Result<Option<ServiceRequestApproval>> {
        Ok(self
            .approvals()
            .await?
            .into_iter()
            .find(|a| a.status == ApprovalStatus::Pending.as_str()))
    }

    /// Move to `to`, dispatching [`ServiceRequestStatusChanged`](events::ServiceRequestStatusChanged).
    ///
    /// # Errors
    ///
    /// Fails when a write or listener fails.
    pub async fn change_status(&mut self, to: ServiceRequestStatus) -> laravel::Result<()> {
        let from = self.current_status();
        if from == to {
            return Ok(());
        }
        update!(self {
            status: to.as_str().to_owned(),
        })
        .await?;
        emit(events::ServiceRequestStatusChanged {
            request: self.clone(),
            from,
            to,
        })
        .await
    }

    /// Requests by `requester`, newest first.
    pub fn requested_by(requester: &Actor) -> Builder<Self> {
        Self::query()
            .filter(
                Self::requester_type.eq(requester.kind.clone())
                    & Self::requester_id.eq(requester.id.clone()),
            )
            .order_by(Self::id.desc())
    }
}

impl ServiceRequestApproval {
    /// Decide this step as `approver`. A rejection rejects the request; when no step is left
    /// pending the request is approved, otherwise the next step is requested.
    ///
    /// # Errors
    ///
    /// `422` when the step was already decided; fails when a write or listener fails.
    pub async fn decide(
        &mut self,
        approver: &Actor,
        approved: bool,
        comment: Option<&str>,
    ) -> laravel::Result<ServiceRequest> {
        if self.status != ApprovalStatus::Pending.as_str() {
            return Err(invalid("This approval step was already decided."));
        }
        let status = if approved {
            ApprovalStatus::Approved
        } else {
            ApprovalStatus::Rejected
        };
        update!(self {
            approver_type: Some(approver.kind.clone()),
            approver_id: Some(approver.id.clone()),
            status: status.as_str().to_owned(),
            comment: comment.map(str::to_owned),
            decided_at: Some(Timestamp::now()),
        })
        .await?;
        emit(events::ApprovalDecisionMade {
            approval: self.clone(),
        })
        .await?;

        let mut request = ServiceRequest::find(self.service_request_id)
            .await?
            .ok_or_else(|| laravel::abort_with(404, "Service request not found."))?;
        if !approved {
            request
                .change_status(ServiceRequestStatus::Rejected)
                .await?;
        } else if let Some(next) = request.next_pending_approval().await? {
            emit(events::ApprovalRequested { approval: next }).await?;
        } else {
            request
                .change_status(ServiceRequestStatus::Approved)
                .await?;
        }
        Ok(request)
    }
}
