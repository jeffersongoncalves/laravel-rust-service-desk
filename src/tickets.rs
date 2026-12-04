//! Ticket, comment, attachment, watcher, tag and department operations.

use std::time::Duration;

use laravel::db::{Builder, Json};
use laravel::model::{create, update};
use laravel::str::Str;
use laravel::time::Timestamp;
use serde_json::{Map, Value, json};

use crate::events::{self, emit};
use crate::models::{
    Category, Department, DepartmentOperator, Tag, Taggable, Ticket, TicketAttachment,
    TicketComment, TicketHistory, TicketWatcher,
};
use crate::{Actor, CommentType, HistoryAction, TicketPriority, TicketStatus, settings, sla};

pub(crate) fn invalid(message: impl Into<String>) -> laravel::Error {
    laravel::abort_with(422, message.into())
}

struct Entry<'a> {
    action: HistoryAction,
    by: Option<&'a Actor>,
    field: Option<&'a str>,
    old: Option<String>,
    new: Option<String>,
    description: String,
}

impl Entry<'_> {
    fn new(action: HistoryAction, description: impl Into<String>) -> Self {
        Self {
            action,
            by: None,
            field: None,
            old: None,
            new: None,
            description: description.into(),
        }
    }
}

async fn log(ticket_id: i64, entry: Entry<'_>) -> laravel::Result<()> {
    let metadata = entry
        .by
        .map(Actor::snapshot)
        .filter(|s| s.as_object().is_some_and(|o| !o.is_empty()))
        .map(|s| Json(json!({ "performer": s })));
    create!(TicketHistory {
        ticket_id,
        performer_type: entry.by.map(|a| a.kind.clone()),
        performer_id: entry.by.map(|a| a.id.clone()),
        action: entry.action.as_str().to_owned(),
        field: entry.field.map(str::to_owned),
        old_value: entry.old,
        new_value: entry.new,
        description: Some(entry.description),
        metadata,
        logged_at: Timestamp::now(),
    })
    .await?;
    Ok(())
}

/// A history entry without a performer (SLA, links).
pub(crate) async fn log_system(
    ticket_id: i64,
    action: HistoryAction,
    description: String,
) -> laravel::Result<()> {
    log(ticket_id, Entry::new(action, description)).await
}

/// What a new ticket needs. Start with [`NewTicket::new`] and set the rest.
#[derive(Debug, Clone, Default)]
pub struct NewTicket {
    pub department_id: i64,
    pub category_id: Option<i64>,
    pub title: String,
    pub description: String,
    /// Default: medium.
    pub priority: Option<TicketPriority>,
    /// Default `web`. The catalog uses `service_request`.
    pub source: Option<String>,
    pub due_at: Option<Timestamp>,
    /// Extra metadata (an object); `requester` and `app` are set by the package.
    pub metadata: Option<Value>,
}

impl NewTicket {
    #[must_use]
    pub fn new(
        department_id: i64,
        title: impl Into<String>,
        description: impl Into<String>,
    ) -> Self {
        Self {
            department_id,
            title: title.into(),
            description: description.into(),
            ..Self::default()
        }
    }
}

async fn is_operator(department_id: i64, actor: &Actor) -> laravel::Result<bool> {
    DepartmentOperator::query()
        .filter(
            DepartmentOperator::department_id.eq(department_id)
                & DepartmentOperator::operator_type.eq(actor.kind.clone())
                & DepartmentOperator::operator_id.eq(actor.id.clone()),
        )
        .exists()
        .await
}

impl Ticket {
    /// Open a ticket for `requester`: reference number, SLA clocks from the matching policy,
    /// `created` history, [`TicketCreated`](events::TicketCreated).
    ///
    /// # Errors
    ///
    /// Fails when the department doesn't exist or a write or listener fails.
    pub async fn open(requester: &Actor, new: NewTicket) -> laravel::Result<Self> {
        let config = settings();
        let mut metadata = match new.metadata {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        };
        metadata.insert("requester".into(), requester.snapshot());
        if let Some(key) = &config.app_key {
            let mut app = Map::new();
            app.insert("key".into(), json!(key));
            if let Some(name) = &config.app_name {
                app.insert("name".into(), json!(name));
            }
            metadata.insert("app".into(), Value::Object(app));
        }
        let uuid = laravel::str::uuid().to_string();
        let mut ticket = create!(Ticket {
            reference_number: format!("TMP-{uuid}"),
            uuid,
            department_id: new.department_id,
            category_id: new.category_id,
            user_type: requester.kind.clone(),
            user_id: requester.id.clone(),
            assigned_to_type: None,
            assigned_to_id: None,
            title: new.title,
            description: new.description,
            status: TicketStatus::Open.as_str().to_owned(),
            priority: new
                .priority
                .unwrap_or(TicketPriority::Medium)
                .as_str()
                .to_owned(),
            source: new.source.unwrap_or_else(|| "web".into()),
            app_key: config.app_key.clone(),
            sla_policy_id: None,
            closed_at: None,
            due_at: new.due_at,
            last_replied_at: None,
            metadata: Some(Json(Value::Object(metadata))),
        })
        .await?;
        // From the id, so concurrent inserts never share a number.
        let reference = format!("{}-{:05}", config.reference_prefix, ticket.id);
        update!(ticket {
            reference_number: reference,
        })
        .await?;
        let mut entry = Entry::new(HistoryAction::Created, "Ticket created.");
        entry.by = Some(requester);
        log(ticket.id, entry).await?;
        if config.sla_auto_apply {
            sla::apply(&mut ticket, None).await?;
        }
        emit(events::TicketCreated {
            ticket: ticket.clone(),
        })
        .await?;
        Ok(ticket)
    }

    #[must_use]
    pub fn current_status(&self) -> TicketStatus {
        self.status.parse().unwrap_or(TicketStatus::Open)
    }

    #[must_use]
    pub fn current_priority(&self) -> TicketPriority {
        self.priority.parse().unwrap_or(TicketPriority::Medium)
    }

    #[must_use]
    pub fn requester(&self) -> Actor {
        Actor::new(self.user_type.clone(), self.user_id.clone())
    }

    #[must_use]
    pub fn assignee(&self) -> Option<Actor> {
        Some(Actor::new(
            self.assigned_to_type.clone()?,
            self.assigned_to_id.clone()?,
        ))
    }

    fn is_requester(&self, actor: &Actor) -> bool {
        actor.kind == self.user_type && actor.id == self.user_id
    }

    /// Move to `to` when the transition is allowed. With `by`, only an operator of the ticket's
    /// department may change status; the requester may only close or reopen their own ticket.
    /// Closing stamps `closed_at`, reopening clears it; pause statuses pause the SLA clocks.
    ///
    /// # Errors
    ///
    /// `422` for a disallowed transition, `403` for an unauthorized `by`, or when a write or
    /// listener fails.
    pub async fn change_status(
        &mut self,
        to: TicketStatus,
        by: Option<&Actor>,
    ) -> laravel::Result<()> {
        let from = self.current_status();
        if from == to {
            return Ok(());
        }
        if !from.can_transition_to(to, settings().allow_reopen) {
            return Err(invalid(format!(
                "Cannot transition ticket from {from} to {to}."
            )));
        }
        let reopened = from == TicketStatus::Closed && to == TicketStatus::Open;
        if let Some(actor) = by
            && !is_operator(self.department_id, actor).await?
            && !(self.is_requester(actor) && (to == TicketStatus::Closed || reopened))
        {
            return Err(laravel::abort_with(
                403,
                format!("Not allowed to change ticket {}.", self.reference_number),
            ));
        }
        let closed_at = match to {
            TicketStatus::Closed => Some(Timestamp::now()),
            _ if reopened => None,
            _ => self.closed_at,
        };
        update!(self {
            status: to.as_str().to_owned(),
            closed_at,
        })
        .await?;
        sla::track_status(self.id, from, to).await?;

        let mut entry = Entry::new(
            HistoryAction::StatusChanged,
            format!("Status changed from {from} to {to}."),
        );
        entry.by = by;
        entry.field = Some("status");
        entry.old = Some(from.to_string());
        entry.new = Some(to.to_string());
        log(self.id, entry).await?;
        emit(events::TicketStatusChanged {
            ticket: self.clone(),
            from,
            to,
            by: by.cloned(),
        })
        .await?;

        if to == TicketStatus::Closed {
            let mut entry = Entry::new(HistoryAction::Closed, "Ticket closed.");
            entry.by = by;
            log(self.id, entry).await?;
            emit(events::TicketClosed {
                ticket: self.clone(),
                by: by.cloned(),
            })
            .await?;
        }
        if reopened {
            let mut entry = Entry::new(HistoryAction::Reopened, "Ticket reopened.");
            entry.by = by;
            log(self.id, entry).await?;
            emit(events::TicketReopened {
                ticket: self.clone(),
                by: by.cloned(),
            })
            .await?;
        }
        Ok(())
    }

    /// # Errors
    ///
    /// As [`Self::change_status`].
    pub async fn close(&mut self, by: Option<&Actor>) -> laravel::Result<()> {
        self.change_status(TicketStatus::Closed, by).await
    }

    /// # Errors
    ///
    /// As [`Self::change_status`] (`422` when reopening is disabled).
    pub async fn reopen(&mut self, by: Option<&Actor>) -> laravel::Result<()> {
        self.change_status(TicketStatus::Open, by).await
    }

    /// # Errors
    ///
    /// Fails when a write or listener fails.
    pub async fn change_priority(
        &mut self,
        to: TicketPriority,
        by: Option<&Actor>,
    ) -> laravel::Result<()> {
        let from = self.current_priority();
        if from == to {
            return Ok(());
        }
        update!(self {
            priority: to.as_str().to_owned(),
        })
        .await?;
        let mut entry = Entry::new(
            HistoryAction::PriorityChanged,
            format!("Priority changed from {from} to {to}."),
        );
        entry.by = by;
        entry.field = Some("priority");
        entry.old = Some(from.to_string());
        entry.new = Some(to.to_string());
        log(self.id, entry).await?;
        emit(events::TicketPriorityChanged {
            ticket: self.clone(),
            from,
            to,
            by: by.cloned(),
        })
        .await
    }

    /// # Errors
    ///
    /// Fails when a write or listener fails.
    pub async fn assign(&mut self, operator: &Actor, by: Option<&Actor>) -> laravel::Result<()> {
        update!(self {
            assigned_to_type: Some(operator.kind.clone()),
            assigned_to_id: Some(operator.id.clone()),
        })
        .await?;
        let mut entry = Entry::new(HistoryAction::Assigned, "Ticket assigned.");
        entry.by = by;
        entry.field = Some("assigned_to");
        entry.new = Some(operator.id.clone());
        log(self.id, entry).await?;
        emit(events::TicketAssigned {
            ticket: self.clone(),
            operator: operator.clone(),
            by: by.cloned(),
        })
        .await
    }

    /// # Errors
    ///
    /// Fails when a write or listener fails.
    pub async fn unassign(&mut self, by: Option<&Actor>) -> laravel::Result<()> {
        let old = self.assigned_to_id.clone();
        update!(self {
            assigned_to_type: None,
            assigned_to_id: None,
        })
        .await?;
        let mut entry = Entry::new(HistoryAction::Unassigned, "Ticket unassigned.");
        entry.by = by;
        entry.field = Some("assigned_to");
        entry.old = old;
        log(self.id, entry).await?;
        emit(events::TicketUnassigned {
            ticket: self.clone(),
            by: by.cloned(),
        })
        .await
    }

    async fn comment(
        &mut self,
        author: Option<&Actor>,
        body: &str,
        kind: CommentType,
    ) -> laravel::Result<TicketComment> {
        let metadata = author.map(|a| Json(json!({ "author": a.snapshot() })));
        let comment = create!(TicketComment {
            uuid: laravel::str::uuid().to_string(),
            ticket_id: self.id,
            author_type: author.map(|a| a.kind.clone()),
            author_id: author.map(|a| a.id.clone()),
            body: body.to_owned(),
            comment_type: kind.as_str().to_owned(),
            is_internal: kind == CommentType::Note,
            metadata,
        })
        .await?;
        if kind == CommentType::System {
            return Ok(comment);
        }
        update!(self {
            last_replied_at: Some(Timestamp::now()),
        })
        .await?;
        if kind == CommentType::Reply && author.is_some_and(|a| !self.is_requester(a)) {
            sla::record_first_response(self.id).await?;
        }
        let mut entry = Entry::new(
            HistoryAction::CommentAdded,
            format!("Comment added (type: {kind})."),
        );
        entry.by = author;
        log(self.id, entry).await?;
        emit(events::CommentAdded {
            ticket: self.clone(),
            comment: comment.clone(),
        })
        .await?;
        Ok(comment)
    }

    /// A public reply. The first one from someone other than the requester stops the SLA
    /// first-response clock.
    ///
    /// # Errors
    ///
    /// Fails when a write or listener fails.
    pub async fn reply(&mut self, author: &Actor, body: &str) -> laravel::Result<TicketComment> {
        self.comment(Some(author), body, CommentType::Reply).await
    }

    /// An internal note (`is_internal`), never a first response.
    ///
    /// # Errors
    ///
    /// Fails when a write or listener fails.
    pub async fn note(&mut self, author: &Actor, body: &str) -> laravel::Result<TicketComment> {
        self.comment(Some(author), body, CommentType::Note).await
    }

    /// A comment without an author. No event, history or `last_replied_at`.
    ///
    /// # Errors
    ///
    /// Fails when the insert fails.
    pub async fn system_comment(&mut self, body: &str) -> laravel::Result<TicketComment> {
        self.comment(None, body, CommentType::System).await
    }

    /// Comments, oldest first; internal notes only when `include_internal`.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn comments(&self, include_internal: bool) -> laravel::Result<Vec<TicketComment>> {
        let mut query = TicketComment::query().filter(TicketComment::ticket_id.eq(self.id));
        if !include_internal {
            query = query.filter(TicketComment::is_internal.eq(false));
        }
        query.order_by(TicketComment::id.asc()).get().await
    }

    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn history(&self) -> laravel::Result<Vec<TicketHistory>> {
        TicketHistory::query()
            .filter(TicketHistory::ticket_id.eq(self.id))
            .order_by(TicketHistory::id.asc())
            .get()
            .await
    }

    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn attachments(&self) -> laravel::Result<Vec<TicketAttachment>> {
        TicketAttachment::query()
            .filter(TicketAttachment::ticket_id.eq(self.id))
            .order_by(TicketAttachment::id.asc())
            .get()
            .await
    }

    /// Store a file on the attachment disk under `<path>/<ticket uuid>/` and record it.
    ///
    /// # Errors
    ///
    /// `422` for a disallowed extension or a file over the size limit; fails when the disk or a
    /// write fails.
    pub async fn attach(
        &self,
        uploader: &Actor,
        file_name: &str,
        contents: impl Into<Vec<u8>>,
        comment: Option<&TicketComment>,
    ) -> laravel::Result<TicketAttachment> {
        let config = settings();
        let contents = contents.into();
        let name = file_name.replace('\\', "/");
        let name = name.rsplit('/').next().unwrap_or_default();
        let extension = name
            .rsplit_once('.')
            .map(|(_, ext)| ext.to_lowercase())
            .unwrap_or_default();
        if !config.allowed_extensions.contains(&extension) {
            return Err(invalid(format!(
                "Files of type `{extension}` aren't allowed."
            )));
        }
        if contents.len() as u64 > config.max_file_size_kb * 1024 {
            return Err(invalid(format!(
                "Files may be at most {} KB.",
                config.max_file_size_kb
            )));
        }
        let uuid = laravel::str::uuid().to_string();
        let path = format!(
            "{}/{}/{uuid}-{name}",
            config.attachment_path.trim_matches('/'),
            self.uuid
        );
        let disk = laravel::storage::disk(&config.attachment_disk)?;
        let size = i64::try_from(contents.len()).unwrap_or(i64::MAX);
        disk.put(&path, contents).await?;
        let mime_type = disk.mime_type(&path).await.ok().flatten();
        let attachment = create!(TicketAttachment {
            uuid,
            ticket_id: self.id,
            comment_id: comment.map(|c| c.id),
            uploaded_by_type: uploader.kind.clone(),
            uploaded_by_id: uploader.id.clone(),
            file_name: name.to_owned(),
            file_path: path,
            disk: config.attachment_disk.clone(),
            mime_type,
            file_size: size,
        })
        .await?;
        let mut entry = Entry::new(
            HistoryAction::AttachmentAdded,
            format!("Attachment added: {name}."),
        );
        entry.by = Some(uploader);
        log(self.id, entry).await?;
        emit(events::AttachmentAdded {
            ticket: self.clone(),
            attachment: attachment.clone(),
        })
        .await?;
        Ok(attachment)
    }

    /// Follow the ticket (no-op when already watching).
    ///
    /// # Errors
    ///
    /// Fails when a query fails.
    pub async fn watch(&self, watcher: &Actor) -> laravel::Result<()> {
        if self.watched_by(watcher).exists().await? {
            return Ok(());
        }
        create!(TicketWatcher {
            ticket_id: self.id,
            watcher_type: watcher.kind.clone(),
            watcher_id: watcher.id.clone(),
            watched_at: Timestamp::now(),
        })
        .await?;
        Ok(())
    }

    /// # Errors
    ///
    /// Fails when the delete fails.
    pub async fn unwatch(&self, watcher: &Actor) -> laravel::Result<()> {
        self.watched_by(watcher).delete().await?;
        Ok(())
    }

    fn watched_by(&self, watcher: &Actor) -> Builder<TicketWatcher> {
        TicketWatcher::query().filter(
            TicketWatcher::ticket_id.eq(self.id)
                & TicketWatcher::watcher_type.eq(watcher.kind.clone())
                & TicketWatcher::watcher_id.eq(watcher.id.clone()),
        )
    }

    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn watchers(&self) -> laravel::Result<Vec<Actor>> {
        Ok(TicketWatcher::query()
            .filter(TicketWatcher::ticket_id.eq(self.id))
            .get()
            .await?
            .into_iter()
            .map(|w| Actor::new(w.watcher_type, w.watcher_id))
            .collect())
    }

    /// Replace the ticket's tags with `tag_ids`; logs and dispatches
    /// [`TicketTagsChanged`](events::TicketTagsChanged) when something changed.
    ///
    /// # Errors
    ///
    /// Fails when a query, a write or a listener fails.
    pub async fn sync_tags(&self, tag_ids: &[i64], by: Option<&Actor>) -> laravel::Result<()> {
        let (added, removed) = sync_taggables(TICKET, self.id, tag_ids).await?;
        if added.is_empty() && removed.is_empty() {
            return Ok(());
        }
        let mut entry = Entry::new(HistoryAction::TagsChanged, "Tags changed.");
        entry.by = by;
        entry.field = Some("tags");
        log(self.id, entry).await?;
        emit(events::TicketTagsChanged {
            ticket: self.clone(),
            added,
            removed,
        })
        .await
    }

    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn tags(&self) -> laravel::Result<Vec<Tag>> {
        tags_of(TICKET, self.id).await
    }

    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn find_by_uuid(uuid: &str) -> laravel::Result<Option<Self>> {
        Self::query().filter(Self::uuid.eq(uuid)).first().await
    }

    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn find_by_reference(reference: &str) -> laravel::Result<Option<Self>> {
        Self::query()
            .filter(Self::reference_number.eq(reference))
            .first()
            .await
    }

    /// Tickets opened by `requester`, newest first. Add filters after it; they can't widen it.
    pub fn opened_by(requester: &Actor) -> Builder<Self> {
        Self::query()
            .filter(
                Self::user_type.eq(requester.kind.clone()) & Self::user_id.eq(requester.id.clone()),
            )
            .order_by(Self::id.desc())
    }

    /// Tickets assigned to `operator`.
    pub fn assigned_to(operator: &Actor) -> Builder<Self> {
        Self::query().filter(
            Self::assigned_to_type.eq(Some(operator.kind.clone()))
                & Self::assigned_to_id.eq(Some(operator.id.clone())),
        )
    }

    /// Not resolved or closed.
    pub fn active() -> Builder<Self> {
        Self::query().filter(Self::status.ne("resolved") & Self::status.ne("closed"))
    }

    /// Open tickets nobody is assigned to.
    pub fn unassigned() -> Builder<Self> {
        Self::active().filter(Self::assigned_to_id.is_null())
    }

    /// Open tickets past `due_at`.
    pub fn overdue() -> Builder<Self> {
        Self::active().filter(Self::due_at.lt(Timestamp::now()))
    }

    /// Title, reference or description containing `text` (wildcards in `text` match literally).
    pub fn search(text: &str) -> Builder<Self> {
        Self::query().filter(laravel::db::any([
            Self::title.contains(text),
            Self::reference_number.contains(text),
            Self::description.contains(text),
        ]))
    }
}

pub(crate) const TICKET: &str = "ticket";
pub(crate) const ARTICLE: &str = "kb_article";

/// Make `kind`/`id` carry exactly `tag_ids`; returns (added, removed).
pub(crate) async fn sync_taggables(
    kind: &str,
    id: i64,
    tag_ids: &[i64],
) -> laravel::Result<(Vec<i64>, Vec<i64>)> {
    let current: Vec<i64> = Taggable::query()
        .filter(Taggable::taggable_type.eq(kind) & Taggable::taggable_id.eq(id))
        .get()
        .await?
        .into_iter()
        .map(|t| t.tag_id)
        .collect();
    let removed: Vec<i64> = current
        .iter()
        .copied()
        .filter(|t| !tag_ids.contains(t))
        .collect();
    let mut added = Vec::new();
    for &tag_id in tag_ids {
        if !current.contains(&tag_id) && !added.contains(&tag_id) {
            create!(Taggable {
                tag_id,
                taggable_type: kind.to_owned(),
                taggable_id: id,
            })
            .await?;
            added.push(tag_id);
        }
    }
    if !removed.is_empty() {
        Taggable::query()
            .filter(
                Taggable::taggable_type.eq(kind)
                    & Taggable::taggable_id.eq(id)
                    & Taggable::tag_id.is_in(removed.clone()),
            )
            .delete()
            .await?;
    }
    Ok((added, removed))
}

pub(crate) async fn tags_of(kind: &str, id: i64) -> laravel::Result<Vec<Tag>> {
    let ids: Vec<i64> = Taggable::query()
        .filter(Taggable::taggable_type.eq(kind) & Taggable::taggable_id.eq(id))
        .get()
        .await?
        .into_iter()
        .map(|t| t.tag_id)
        .collect();
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    Tag::query()
        .filter(Tag::id.is_in(ids))
        .order_by(Tag::name.asc())
        .get()
        .await
}

impl Tag {
    /// Create a tag; the slug comes from the name.
    ///
    /// # Errors
    ///
    /// Fails when the name or slug is taken.
    pub async fn make(name: &str, color: Option<&str>) -> laravel::Result<Self> {
        create!(Tag {
            name: name.to_owned(),
            slug: name.slug(),
            color: color.map(str::to_owned),
            description: None,
        })
        .await
    }
}

impl TicketAttachment {
    /// The file's bytes.
    ///
    /// # Errors
    ///
    /// Fails when the disk can't read it.
    pub async fn contents(&self) -> laravel::Result<Vec<u8>> {
        Ok(laravel::storage::disk(&self.disk)?
            .get(&self.file_path)
            .await?
            .to_vec())
    }

    /// Delete the file and the row.
    ///
    /// # Errors
    ///
    /// Fails when the disk, a write or a listener fails.
    pub async fn remove(self, by: Option<&Actor>) -> laravel::Result<()> {
        laravel::storage::disk(&self.disk)?
            .delete(&self.file_path)
            .await?;
        let mut entry = Entry::new(
            HistoryAction::AttachmentRemoved,
            format!("Attachment removed: {}.", self.file_name),
        );
        entry.by = by;
        log(self.ticket_id, entry).await?;
        if let Some(ticket) = Ticket::find(self.ticket_id).await? {
            emit(events::AttachmentRemoved {
                ticket,
                attachment: self.clone(),
                by: by.cloned(),
            })
            .await?;
        }
        self.delete().await?;
        Ok(())
    }
}

/// Close tickets in `status` not updated for `days` days. `dry_run` only lists them.
///
/// # Errors
///
/// Fails when a query, a write or a listener fails.
pub async fn close_stale(
    days: u64,
    status: TicketStatus,
    dry_run: bool,
) -> laravel::Result<Vec<Ticket>> {
    let cutoff = Timestamp::now() - Duration::from_secs(days * 86_400);
    let tickets = Ticket::query()
        .filter(Ticket::status.eq(status.as_str()) & Ticket::updated_at.lt(cutoff))
        .get()
        .await?;
    if dry_run {
        return Ok(tickets);
    }
    let mut closed = Vec::with_capacity(tickets.len());
    for mut ticket in tickets {
        ticket.close(None).await?;
        closed.push(ticket);
    }
    Ok(closed)
}

impl Department {
    /// Create a department; the slug comes from the name.
    ///
    /// # Errors
    ///
    /// Fails when the name or slug is taken.
    pub async fn make(name: &str, description: Option<&str>) -> laravel::Result<Self> {
        create!(Department {
            name: name.to_owned(),
            slug: name.slug(),
            description: description.map(str::to_owned),
            email: None,
        })
        .await
    }

    /// Active departments by `sort_order`.
    pub fn active() -> Builder<Self> {
        Self::query()
            .filter(Self::is_active.eq(true))
            .order_by(Self::sort_order.asc())
    }

    /// Add `operator` (or change their role).
    ///
    /// # Errors
    ///
    /// Fails when a query fails.
    pub async fn add_operator(&self, operator: &Actor, role: &str) -> laravel::Result<()> {
        match self.operator_row(operator).first().await? {
            Some(mut row) => {
                update!(row {
                    role: role.to_owned(),
                })
                .await?;
            }
            None => {
                create!(DepartmentOperator {
                    department_id: self.id,
                    operator_type: operator.kind.clone(),
                    operator_id: operator.id.clone(),
                    role: role.to_owned(),
                })
                .await?;
            }
        }
        Ok(())
    }

    /// # Errors
    ///
    /// Fails when the delete fails.
    pub async fn remove_operator(&self, operator: &Actor) -> laravel::Result<()> {
        self.operator_row(operator).delete().await?;
        Ok(())
    }

    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn has_operator(&self, operator: &Actor) -> laravel::Result<bool> {
        is_operator(self.id, operator).await
    }

    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn operators(&self) -> laravel::Result<Vec<DepartmentOperator>> {
        DepartmentOperator::query()
            .filter(DepartmentOperator::department_id.eq(self.id))
            .get()
            .await
    }

    fn operator_row(&self, operator: &Actor) -> Builder<DepartmentOperator> {
        DepartmentOperator::query().filter(
            DepartmentOperator::department_id.eq(self.id)
                & DepartmentOperator::operator_type.eq(operator.kind.clone())
                & DepartmentOperator::operator_id.eq(operator.id.clone()),
        )
    }

    /// Active categories of this department by `sort_order`.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn categories(&self) -> laravel::Result<Vec<Category>> {
        Category::query()
            .filter(Category::department_id.eq(self.id) & Category::is_active.eq(true))
            .order_by(Category::sort_order.asc())
            .get()
            .await
    }
}

impl Category {
    /// Create a category in `department_id`; the slug comes from the name.
    ///
    /// # Errors
    ///
    /// Fails when the slug is taken in that department.
    pub async fn make(
        department_id: i64,
        name: &str,
        parent_id: Option<i64>,
    ) -> laravel::Result<Self> {
        create!(Category {
            department_id,
            parent_id,
            name: name.to_owned(),
            slug: name.slug(),
            description: None,
        })
        .await
    }
}
