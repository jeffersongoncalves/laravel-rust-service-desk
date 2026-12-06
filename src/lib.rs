//! IT service desk for Laravel for Rust.
//!
//! Tickets with departments, categories, comments, attachments, watchers, tags and an audit
//! history; SLA policies with per-priority targets on business hours schedules (timezones,
//! holidays, pauses, breach and near-breach checks); a service catalog with request forms and
//! approvals; and a versioned knowledge base with feedback and ticket suggestions. Every change
//! dispatches an event from [`events`].

mod catalog;
mod enums;
pub mod events;
mod kb;
mod models;
mod sla;
mod tickets;

use laravel::config::{Config, Env};
use laravel::console::clap;
use laravel::container::Registrar;
use laravel::foundation::ServiceProvider;
use serde_json::{Map, Value, json};

pub use catalog::{NewFormField, NewService};
pub use enums::{
    ApprovalStatus, ArticleStatus, CommentType, FormFieldType, HistoryAction, ServiceRequestStatus,
    SlaBreachType, TicketPriority, TicketStatus, Visibility,
};
pub use kb::{ArticleChanges, NewArticle};
pub use models::{
    BusinessHoursSchedule, BusinessHoursTimeSlot, Category, Department, DepartmentOperator,
    Holiday, KbArticle, KbArticleFeedback, KbArticleTicket, KbArticleVersion, KbCategory, Service,
    ServiceCategory, ServiceFormField, ServiceRequest, ServiceRequestApproval, SlaPolicy,
    SlaTarget, Tag, Taggable, Ticket, TicketAttachment, TicketComment, TicketHistory, TicketSla,
    TicketWatcher,
};
pub use sla::{Breach, BusinessCalendar, check_breaches, check_near_breaches, due_date};
pub use tickets::{NewTicket, close_stale};

/// Who acts: a user type label and its id (any key type), plus optional display fields copied
/// into metadata, so the ticket still names them after a rename or delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Actor {
    pub kind: String,
    pub id: String,
    pub name: Option<String>,
    pub email: Option<String>,
}

impl Actor {
    #[must_use]
    pub fn new(kind: impl Into<String>, id: impl ToString) -> Self {
        Self {
            kind: kind.into(),
            id: id.to_string(),
            name: None,
            email: None,
        }
    }

    #[must_use]
    pub fn named(mut self, name: impl Into<String>, email: Option<String>) -> Self {
        self.name = Some(name.into());
        self.email = email;
        self
    }

    /// `{"name": .., "email": ..}` with only the fields that are set.
    #[must_use]
    pub fn snapshot(&self) -> Value {
        let mut map = Map::new();
        if let Some(name) = &self.name {
            map.insert("name".into(), json!(name));
        }
        if let Some(email) = &self.email {
            map.insert("email".into(), json!(email));
        }
        Value::Object(map)
    }
}

/// Package config, read from `SERVICE_DESK_*` env vars.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServiceDeskConfig {
    /// Reference numbers are `<prefix>-00042`. Default `SD`.
    pub reference_prefix: String,
    /// `SERVICE_DESK_ALLOW_REOPEN`, default true: closed tickets may go back to open.
    pub allow_reopen: bool,
    /// `SERVICE_DESK_AUTO_CLOSE_DAYS`: `service-desk:close-stale` closes resolved tickets idle
    /// this long.
    pub auto_close_days: Option<u64>,
    /// `SERVICE_DESK_APP_KEY` / `SERVICE_DESK_APP_NAME`: stamped on tickets when several apps
    /// share the tables.
    pub app_key: Option<String>,
    pub app_name: Option<String>,
    /// `SERVICE_DESK_ATTACHMENT_DISK`, default `local`.
    pub attachment_disk: String,
    pub attachment_path: String,
    pub allowed_extensions: Vec<String>,
    pub max_file_size_kb: u64,
    /// `SERVICE_DESK_SLA_ENABLED`, default true.
    pub sla_enabled: bool,
    /// `SERVICE_DESK_SLA_AUTO_APPLY`, default true: new tickets get the matching policy.
    pub sla_auto_apply: bool,
    /// `SERVICE_DESK_NEAR_BREACH_MINUTES`, default 30.
    pub near_breach_minutes: u64,
    /// Statuses that pause the SLA clocks. Default `on_hold`.
    pub pause_on_statuses: Vec<TicketStatus>,
    /// `SERVICE_DESK_DEFAULT_SCHEDULE_ID`: schedule for policies without one (else the active
    /// default schedule).
    pub default_schedule_id: Option<i64>,
    /// `SERVICE_DESK_CATALOG_AUTO_TICKET`, default true: service requests open a ticket.
    pub catalog_auto_ticket: bool,
    /// `SERVICE_DESK_KB_ENABLED`, default true (ticket suggestions).
    pub kb_enabled: bool,
    /// `SERVICE_DESK_KB_VERSIONING`, default true.
    pub kb_versioning: bool,
}

impl Default for ServiceDeskConfig {
    fn default() -> Self {
        Self {
            reference_prefix: "SD".into(),
            allow_reopen: true,
            auto_close_days: None,
            app_key: None,
            app_name: None,
            attachment_disk: "local".into(),
            attachment_path: "service-desk/attachments".into(),
            allowed_extensions: [
                "jpg", "jpeg", "png", "gif", "pdf", "doc", "docx", "xls", "xlsx", "csv", "txt",
                "zip",
            ]
            .map(str::to_owned)
            .to_vec(),
            max_file_size_kb: 10_240,
            sla_enabled: true,
            sla_auto_apply: true,
            near_breach_minutes: 30,
            pause_on_statuses: vec![TicketStatus::OnHold],
            default_schedule_id: None,
            catalog_auto_ticket: true,
            kb_enabled: true,
            kb_versioning: true,
        }
    }
}

pub(crate) fn settings() -> ServiceDeskConfig {
    laravel::config::config()
        .section::<ServiceDeskConfig>()
        .clone()
}

/// `service-desk:check-sla-breaches [--dry-run] [--near MINUTES]`.
#[derive(clap::Parser)]
#[command(
    name = "service-desk:check-sla-breaches",
    about = "Flag SLA breaches and warn about clocks close to their due date"
)]
pub struct CheckSlaBreachesCommand {
    /// Show what would be flagged without flagging or dispatching.
    #[arg(long)]
    dry_run: bool,
    /// Near-breach window in minutes (default: SERVICE_DESK_NEAR_BREACH_MINUTES).
    #[arg(long)]
    near: Option<u64>,
}

#[laravel::console::command]
impl CheckSlaBreachesCommand {
    async fn handle(self) -> laravel::Result<()> {
        let verb = if self.dry_run {
            "Would flag"
        } else {
            "Flagged"
        };
        let breaches = check_breaches(self.dry_run).await?;
        for breach in &breaches {
            println!(
                "  {verb} {} breach: {}",
                breach.kind, breach.ticket.reference_number
            );
        }
        let near = check_near_breaches(self.near, self.dry_run).await?;
        for warning in &near {
            println!(
                "  Near {} breach: {} ({} min left)",
                warning.kind, warning.ticket.reference_number, warning.minutes_remaining
            );
        }
        println!(
            "{} breach(es), {} near breach(es).",
            breaches.len(),
            near.len()
        );
        Ok(())
    }
}

/// `service-desk:close-stale [--days N] [--status resolved] [--dry-run]`.
#[derive(clap::Parser)]
#[command(
    name = "service-desk:close-stale",
    about = "Close tickets idle for a number of days"
)]
pub struct CloseStaleCommand {
    /// Days of inactivity (default: SERVICE_DESK_AUTO_CLOSE_DAYS).
    #[arg(long)]
    days: Option<u64>,
    /// Only tickets in this status.
    #[arg(long, default_value = "resolved")]
    status: String,
    /// Show what would be closed without closing.
    #[arg(long)]
    dry_run: bool,
}

#[laravel::console::command]
impl CloseStaleCommand {
    async fn handle(self) -> laravel::Result<()> {
        let Some(days) = self.days.or(settings().auto_close_days) else {
            println!(
                "Auto-close is not configured. Set SERVICE_DESK_AUTO_CLOSE_DAYS or use --days."
            );
            return Ok(());
        };
        let tickets = close_stale(days, self.status.parse()?, self.dry_run).await?;
        let verb = if self.dry_run {
            "Would close"
        } else {
            "Closed"
        };
        for ticket in &tickets {
            println!("  {verb}: {} - {}", ticket.reference_number, ticket.title);
        }
        println!("{verb} {} stale ticket(s).", tickets.len());
        Ok(())
    }
}

/// Reads `SERVICE_DESK_*`, registers the migration and the two commands. Schedule them in the app.
pub struct ServiceDeskServiceProvider;

impl ServiceProvider for ServiceDeskServiceProvider {
    fn config(&self, config: &mut Config, env: &Env) {
        let defaults = ServiceDeskConfig::default();
        config.set(ServiceDeskConfig {
            allow_reopen: env
                .get("SERVICE_DESK_ALLOW_REOPEN")
                .unwrap_or(defaults.allow_reopen),
            auto_close_days: env
                .get::<u64>("SERVICE_DESK_AUTO_CLOSE_DAYS")
                .filter(|&d| d > 0),
            app_key: env
                .get::<String>("SERVICE_DESK_APP_KEY")
                .filter(|k| !k.is_empty()),
            app_name: env
                .get::<String>("SERVICE_DESK_APP_NAME")
                .filter(|n| !n.is_empty()),
            attachment_disk: env
                .get("SERVICE_DESK_ATTACHMENT_DISK")
                .unwrap_or(defaults.attachment_disk.clone()),
            sla_enabled: env
                .get("SERVICE_DESK_SLA_ENABLED")
                .unwrap_or(defaults.sla_enabled),
            sla_auto_apply: env
                .get("SERVICE_DESK_SLA_AUTO_APPLY")
                .unwrap_or(defaults.sla_auto_apply),
            near_breach_minutes: env
                .get("SERVICE_DESK_NEAR_BREACH_MINUTES")
                .unwrap_or(defaults.near_breach_minutes),
            default_schedule_id: env.get("SERVICE_DESK_DEFAULT_SCHEDULE_ID"),
            catalog_auto_ticket: env
                .get("SERVICE_DESK_CATALOG_AUTO_TICKET")
                .unwrap_or(defaults.catalog_auto_ticket),
            kb_enabled: env
                .get("SERVICE_DESK_KB_ENABLED")
                .unwrap_or(defaults.kb_enabled),
            kb_versioning: env
                .get("SERVICE_DESK_KB_VERSIONING")
                .unwrap_or(defaults.kb_versioning),
            ..defaults
        });
    }

    fn register(&self, app: &mut Registrar) {
        app.migrations().add(migrations());
        app.commands().add::<CheckSlaBreachesCommand>();
        app.commands().add::<CloseStaleCommand>();
    }
}

laravel::db::migrations!(fn migrations = "database/migrations");
