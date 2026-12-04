//! The service desk tables.

use laravel::db::Json;
use laravel::model::model;
use laravel::time::Timestamp;
use laravel::time::civil::Date;
use serde_json::Value;

#[model(table = "service_desk_departments")]
pub struct Department {
    pub id: i64,
    pub name: String,
    pub slug: String,
    pub description: Option<String>,
    pub email: Option<String>,
    #[default]
    pub is_active: bool,
    #[default]
    pub sort_order: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model(table = "service_desk_department_operator")]
pub struct DepartmentOperator {
    pub id: i64,
    pub department_id: i64,
    pub operator_type: String,
    pub operator_id: String,
    pub role: String,
    #[default]
    pub email_notifications: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model(table = "service_desk_categories")]
pub struct Category {
    pub id: i64,
    pub department_id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
    pub slug: String,
    pub description: Option<String>,
    #[default]
    pub is_active: bool,
    #[default]
    pub sort_order: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A weekly working calendar in a timezone, with time slots and holidays.
#[model(table = "service_desk_business_hours_schedules")]
pub struct BusinessHoursSchedule {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    /// IANA name, e.g. `America/Sao_Paulo`.
    pub timezone: String,
    #[default]
    pub is_default: bool,
    #[default]
    pub is_active: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model(table = "service_desk_business_hours_time_slots")]
pub struct BusinessHoursTimeSlot {
    pub id: i64,
    pub schedule_id: i64,
    /// 0 = Sunday ... 6 = Saturday.
    pub day_of_week: i32,
    /// `HH:MM` in the schedule's timezone.
    pub start_time: String,
    pub end_time: String,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A day off. Recurring holidays match every year on the same month and day.
#[model(table = "service_desk_holidays")]
pub struct Holiday {
    pub id: i64,
    pub schedule_id: i64,
    pub name: String,
    pub date: Date,
    #[default]
    pub is_recurring: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Targets per priority, on a business hours schedule. The first active policy (by
/// `sort_order`) whose `conditions` match the ticket applies.
#[model(table = "service_desk_sla_policies")]
pub struct SlaPolicy {
    pub id: i64,
    pub name: String,
    pub description: Option<String>,
    pub business_hours_schedule_id: Option<i64>,
    /// `{"department_ids": [..], "category_ids": [..], "priorities": [..], "sources": [..]}`;
    /// an empty or missing list matches everything.
    pub conditions: Option<Json<Value>>,
    #[default]
    pub is_active: bool,
    #[default]
    pub sort_order: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Minutes allowed per clock for one priority.
#[model(table = "service_desk_sla_targets")]
pub struct SlaTarget {
    pub id: i64,
    pub sla_policy_id: i64,
    pub priority: String,
    pub first_response_time: Option<i32>,
    pub next_response_time: Option<i32>,
    pub resolution_time: Option<i32>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model(table = "service_desk_tickets")]
pub struct Ticket {
    pub id: i64,
    pub uuid: String,
    /// `SD-00042`, from the id once inserted.
    pub reference_number: String,
    pub department_id: i64,
    pub category_id: Option<i64>,
    pub user_type: String,
    pub user_id: String,
    pub assigned_to_type: Option<String>,
    pub assigned_to_id: Option<String>,
    pub title: String,
    pub description: String,
    /// A [`TicketStatus`](crate::TicketStatus) value; read it with `current_status()`.
    pub status: String,
    /// A [`TicketPriority`](crate::TicketPriority) value; read it with `current_priority()`.
    pub priority: String,
    pub source: String,
    pub app_key: Option<String>,
    pub sla_policy_id: Option<i64>,
    pub closed_at: Option<Timestamp>,
    pub due_at: Option<Timestamp>,
    pub last_replied_at: Option<Timestamp>,
    /// `requester` / `app` snapshots, `suggested_articles`, plus anything the app adds.
    pub metadata: Option<Json<Value>>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// A ticket's SLA clocks.
#[model(table = "service_desk_ticket_sla")]
pub struct TicketSla {
    pub id: i64,
    pub ticket_id: i64,
    pub sla_policy_id: i64,
    pub priority_at_assignment: String,
    pub first_response_due_at: Option<Timestamp>,
    pub next_response_due_at: Option<Timestamp>,
    pub resolution_due_at: Option<Timestamp>,
    pub first_responded_at: Option<Timestamp>,
    pub resolved_at: Option<Timestamp>,
    #[default]
    pub first_response_breached: bool,
    #[default]
    pub next_response_breached: bool,
    #[default]
    pub resolution_breached: bool,
    #[default]
    pub paused_minutes: i32,
    pub paused_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model(table = "service_desk_ticket_comments")]
pub struct TicketComment {
    pub id: i64,
    pub uuid: String,
    pub ticket_id: i64,
    pub author_type: Option<String>,
    pub author_id: Option<String>,
    pub body: String,
    /// A [`CommentType`](crate::CommentType) value.
    pub comment_type: String,
    pub is_internal: bool,
    pub metadata: Option<Json<Value>>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model(table = "service_desk_ticket_attachments")]
pub struct TicketAttachment {
    pub id: i64,
    pub uuid: String,
    pub ticket_id: i64,
    pub comment_id: Option<i64>,
    pub uploaded_by_type: String,
    pub uploaded_by_id: String,
    pub file_name: String,
    pub file_path: String,
    pub disk: String,
    pub mime_type: Option<String>,
    pub file_size: i64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model(table = "service_desk_ticket_history")]
pub struct TicketHistory {
    pub id: i64,
    pub ticket_id: i64,
    pub performer_type: Option<String>,
    pub performer_id: Option<String>,
    /// A [`HistoryAction`](crate::HistoryAction) value.
    pub action: String,
    pub field: Option<String>,
    pub old_value: Option<String>,
    pub new_value: Option<String>,
    pub description: Option<String>,
    pub metadata: Option<Json<Value>>,
    pub logged_at: Timestamp,
}

#[model(table = "service_desk_ticket_watchers")]
pub struct TicketWatcher {
    pub id: i64,
    pub ticket_id: i64,
    pub watcher_type: String,
    pub watcher_id: String,
    pub watched_at: Timestamp,
}

#[model(table = "service_desk_tags")]
pub struct Tag {
    pub id: i64,
    pub name: String,
    pub slug: String,
    /// Hex, e.g. `#FF5733`.
    pub color: Option<String>,
    pub description: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Tag ↔ record link. `taggable_type` is `ticket` or `kb_article`.
#[model(table = "service_desk_taggables")]
pub struct Taggable {
    pub id: i64,
    pub tag_id: i64,
    pub taggable_type: String,
    pub taggable_id: i64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model(table = "service_desk_service_categories")]
pub struct ServiceCategory {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
    pub slug: String,
    pub description: Option<String>,
    pub icon: Option<String>,
    /// A [`Visibility`](crate::Visibility) value.
    pub visibility: String,
    #[default]
    pub is_active: bool,
    #[default]
    pub sort_order: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Something users can request from the catalog.
#[model(table = "service_desk_services")]
pub struct Service {
    pub id: i64,
    pub category_id: i64,
    /// Applied to the request's ticket instead of the matching policy.
    pub sla_policy_id: Option<i64>,
    /// The request's ticket goes here.
    pub department_id: Option<i64>,
    pub name: String,
    pub slug: String,
    pub description: Option<String>,
    pub long_description: Option<String>,
    pub icon: Option<String>,
    pub requires_approval: bool,
    /// A [`TicketPriority`](crate::TicketPriority) value.
    pub default_priority: String,
    pub expected_duration_minutes: Option<i32>,
    /// A [`Visibility`](crate::Visibility) value.
    pub visibility: String,
    #[default]
    pub is_active: bool,
    #[default]
    pub sort_order: i32,
    pub metadata: Option<Json<Value>>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model(table = "service_desk_service_form_fields")]
pub struct ServiceFormField {
    pub id: i64,
    pub service_id: i64,
    pub name: String,
    pub label: String,
    /// A [`FormFieldType`](crate::FormFieldType) value.
    pub field_type: String,
    pub is_required: bool,
    /// Choices for select / radio / checkbox fields.
    pub options: Option<Json<Value>>,
    pub placeholder: Option<String>,
    pub help_text: Option<String>,
    pub default_value: Option<String>,
    #[default]
    pub sort_order: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model(table = "service_desk_service_requests")]
pub struct ServiceRequest {
    pub id: i64,
    pub uuid: String,
    pub service_id: i64,
    pub ticket_id: Option<i64>,
    pub requester_type: String,
    pub requester_id: String,
    pub form_data: Json<Value>,
    /// A [`ServiceRequestStatus`](crate::ServiceRequestStatus) value.
    pub status: String,
    pub notes: Option<String>,
    pub metadata: Option<Json<Value>>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// One approval step. `approver_*` is set by whoever decides.
#[model(table = "service_desk_service_request_approvals")]
pub struct ServiceRequestApproval {
    pub id: i64,
    pub service_request_id: i64,
    pub approver_type: Option<String>,
    pub approver_id: Option<String>,
    /// An [`ApprovalStatus`](crate::ApprovalStatus) value.
    pub status: String,
    pub comment: Option<String>,
    pub step_order: i32,
    pub decided_at: Option<Timestamp>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model(table = "service_desk_kb_categories")]
pub struct KbCategory {
    pub id: i64,
    pub parent_id: Option<i64>,
    pub name: String,
    pub slug: String,
    pub description: Option<String>,
    pub icon: Option<String>,
    /// A [`Visibility`](crate::Visibility) value.
    pub visibility: String,
    #[default]
    pub is_active: bool,
    #[default]
    pub sort_order: i32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model(table = "service_desk_kb_articles")]
pub struct KbArticle {
    pub id: i64,
    pub uuid: String,
    pub category_id: i64,
    pub title: String,
    pub slug: String,
    pub content: String,
    pub excerpt: Option<String>,
    pub author_type: String,
    pub author_id: String,
    /// An [`ArticleStatus`](crate::ArticleStatus) value.
    pub status: String,
    /// A [`Visibility`](crate::Visibility) value (`public` or `internal`).
    pub visibility: String,
    pub seo_title: Option<String>,
    pub seo_description: Option<String>,
    #[default]
    pub view_count: i64,
    #[default]
    pub helpful_count: i32,
    #[default]
    pub not_helpful_count: i32,
    pub published_at: Option<Timestamp>,
    #[default]
    pub current_version: i32,
    pub metadata: Option<Json<Value>>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[model(table = "service_desk_kb_article_versions")]
pub struct KbArticleVersion {
    pub id: i64,
    pub article_id: i64,
    pub version_number: i32,
    pub title: String,
    pub content: String,
    pub excerpt: Option<String>,
    pub editor_type: String,
    pub editor_id: String,
    pub change_notes: Option<String>,
    pub versioned_at: Timestamp,
}

#[model(table = "service_desk_kb_article_feedback")]
pub struct KbArticleFeedback {
    pub id: i64,
    pub article_id: i64,
    pub user_type: Option<String>,
    pub user_id: Option<String>,
    pub is_helpful: bool,
    pub comment: Option<String>,
    pub ip_address: Option<String>,
    pub given_at: Timestamp,
}

#[model(table = "service_desk_kb_article_ticket")]
pub struct KbArticleTicket {
    pub id: i64,
    pub article_id: i64,
    pub ticket_id: i64,
    pub linked_at: Timestamp,
}
