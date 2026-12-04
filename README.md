![Laravel Rust Service Desk](banners/laravel-rust-service-desk.png)

# Laravel Rust Service Desk

[![Release](https://img.shields.io/github/v/release/jeffersongoncalves/laravel-rust-service-desk?style=flat-square)](https://github.com/jeffersongoncalves/laravel-rust-service-desk/releases)
[![Tests](https://img.shields.io/github/actions/workflow/status/jeffersongoncalves/laravel-rust-service-desk/tests.yml?branch=main&label=tests&style=flat-square)](https://github.com/jeffersongoncalves/laravel-rust-service-desk/actions/workflows/tests.yml)
[![License](https://img.shields.io/github/license/jeffersongoncalves/laravel-rust-service-desk?style=flat-square)](LICENSE.md)

IT service desk for [Laravel for Rust](https://laravel.com/rust). It covers:

- **Tickets** with reference numbers (`SD-00042`), status rules with operator authorization, priorities, assignment, watchers, tags and search.
- **Organization:** departments with operators, and categories.
- **Comments and attachments:** public replies, internal notes, system comments, and files on any storage disk.
- **Audit history** of every change.
- **SLA policies** with per-priority targets (first response, next response, resolution):
  - business hours schedules with timezones, time slots and holidays
  - pauses, plus breach and near-breach checks
- **Service catalog:** categories, services with request forms, form validation, request tickets and multi-step approvals.
- **Knowledge base:** categories and versioned articles, with publishing, search, feedback, ticket links and suggestions.

Every change dispatches an event, so notifications, webhooks and UIs live in your app.

Rust port of the core of [jeffersongoncalves/laravel-service-desk](https://github.com/jeffersongoncalves/laravel-service-desk).

> Laravel for Rust is in beta (0.x). This crate follows it and may break with it until 1.0.

## Installation

```toml
[dependencies]
laravel-rust-service-desk = { git = "https://github.com/jeffersongoncalves/laravel-rust-service-desk" }
```

```rust
use laravel_rust_service_desk::ServiceDeskServiceProvider;

.with_providers(|providers| {
    providers.add(ServiceDeskServiceProvider);
})
```

Run `migrate`. The tables are prefixed with `service_desk_`.

## Configuration

| Env | Default |
|---|---|
| `SERVICE_DESK_ALLOW_REOPEN` | `true` (closed tickets may go back to open) |
| `SERVICE_DESK_AUTO_CLOSE_DAYS` | off (`service-desk:close-stale` closes resolved tickets idle this long) |
| `SERVICE_DESK_APP_KEY` / `SERVICE_DESK_APP_NAME` | none (stamped on tickets when several apps share the tables) |
| `SERVICE_DESK_ATTACHMENT_DISK` | `local` |
| `SERVICE_DESK_SLA_ENABLED` | `true` |
| `SERVICE_DESK_SLA_AUTO_APPLY` | `true` (new tickets get the matching policy) |
| `SERVICE_DESK_NEAR_BREACH_MINUTES` | `30` |
| `SERVICE_DESK_DEFAULT_SCHEDULE_ID` | none (else the active default schedule) |
| `SERVICE_DESK_CATALOG_AUTO_TICKET` | `true` (service requests open a ticket) |
| `SERVICE_DESK_KB_ENABLED` | `true` (ticket suggestions) |
| `SERVICE_DESK_KB_VERSIONING` | `true` |

Set the rest of `ServiceDeskConfig` in your app's `with_config`:

- reference prefix
- statuses that pause the SLA (default `on_hold`)
- attachment path
- allowed extensions
- maximum file size

## Tickets

Requesters, operators, approvers and authors are `Actor`s: a user type label plus an id of any key type. The optional name and email are copied into metadata, so a ticket still names people after a rename or delete.

```rust
use laravel_rust_service_desk::{Actor, Department, NewTicket, Tag, Ticket, TicketPriority, TicketStatus};

let ada = Actor::new("User", user.id).named("Ada", Some("ada@acme.com".into()));
let bob = Actor::new("User", agent.id);

let it = Department::make("IT Support", None).await?;
it.add_operator(&bob, "agent").await?;

let mut new = NewTicket::new(it.id, "VPN down", "Can't connect from home");
new.priority = Some(TicketPriority::High);
let mut ticket = Ticket::open(&ada, new).await?;   // SLA clocks start here

ticket.assign(&bob, None).await?;
ticket.reply(&bob, "Restarted the gateway").await?; // first response
ticket.note(&bob, "Certificate expired").await?;    // internal note
ticket.attach(&ada, "error.png", bytes, None).await?;
ticket.sync_tags(&[Tag::make("VPN", Some("#FF5733")).await?.id], Some(&bob)).await?;
ticket.change_status(TicketStatus::Resolved, Some(&bob)).await?;

let queue = Ticket::unassigned().get().await?;
let found = Ticket::search("VPN").get().await?;
```

### Status rules

| From | To |
|---|---|
| open | pending, in_progress, on_hold, resolved, closed |
| pending | open, in_progress, on_hold, resolved, closed |
| in_progress | pending, on_hold, resolved, closed |
| on_hold | open, pending, in_progress, resolved, closed |
| resolved | open, closed |
| closed | open (when reopening is allowed) |

Rules on who may move a ticket:

- Any other move fails with `422`.
- With a `by` actor, only an operator of the ticket's department may change the status (`403` otherwise).
- The requester may only close or reopen their own ticket.
- Without a `by` actor (system jobs), no check runs.

## SLA

```rust
use laravel_rust_service_desk::{BusinessHoursSchedule, SlaPolicy, TicketPriority};

let office = BusinessHoursSchedule::make("Office", "America/Sao_Paulo", true).await?;
for day in 1..=5 {
    office.add_slot(day, "09:00", "18:00").await?;     // Sunday = 0
}
office.add_holiday("Christmas", date(2026, 12, 25), true).await?;

// SlaPolicy rows: name, business_hours_schedule_id, conditions, sort_order.
policy.set_target(TicketPriority::High, Some(60), Some(240), Some(480)).await?; // minutes
```

How a policy is chosen and how the clocks run:

- **Choice:** the first active policy by `sort_order` whose `conditions` match the ticket applies. Conditions are `{"department_ids": [..], "category_ids": [..], "priorities": [..], "sources": [..]}`, and a missing list matches everything.
- **Due dates:** the policy's target for the ticket's priority sets them, counted in working time on the policy's schedule. Without a schedule, the default one is used; without that, wall-clock time.
- **Pause:** entering a pause status (`on_hold`) pauses the clocks. Leaving it pushes the open due dates forward by the paused time.
- **First response:** the first public reply from anyone other than the requester stops the first-response clock.
- **Resolution:** `resolved` stops the resolution clock.

Two commands, to schedule in your app:

```rust
app.schedule().command("service-desk:check-sla-breaches").every_five_minutes();
app.schedule().command("service-desk:close-stale").daily();
```

- `service-desk:check-sla-breaches [--dry-run] [--near MINUTES]`:
  - flags each breached clock once (history entry plus `SlaBreached`)
  - dispatches `SlaNearBreach` for clocks due soon
  - skips paused, resolved and closed tickets
- `service-desk:close-stale [--days N] [--status resolved] [--dry-run]` closes tickets that have been idle for that long.

`BusinessCalendar` does the working-time math on its own, for your own use: `due_date`, `is_business_hour` and `is_holiday`.

## Service catalog

```rust
use laravel_rust_service_desk::{FormFieldType, NewFormField, NewService, Service, ServiceCategory, ServiceRequest, Visibility};

let hardware = ServiceCategory::make("Hardware", None, Visibility::Public).await?;
let mut new = NewService::new(hardware.id, "New Laptop");
new.department_id = Some(it.id);
new.requires_approval = true;
let laptop = Service::make(new).await?;
laptop.add_field(NewFormField::new("model", "Model", FormFieldType::Select).required().options(["Air", "Pro"])).await?;

let request = ServiceRequest::submit(&laptop, &ada, json!({ "model": "Pro" }), Some("For the new hire")).await?;
let mut step = request.next_pending_approval().await?.unwrap();
let request = step.decide(&manager, true, Some("ok")).await?;  // approved
```

What `submit` does:

1. Validates the form data:
   - required fields
   - choices among the options
   - numbers, emails and URLs
   
   It fails with `422`, naming each invalid field.
2. Opens a ticket in the service's department, with source `service_request` and the service's priority. It uses the service's SLA policy when one is set.
3. When the service requires approval, adds the first approval step.

How approval works:

- Add more steps with `add_approval_step(n)`.
- A rejection rejects the request.
- Approving the last pending step approves it.
- Otherwise, approving a step requests the next one.

## Knowledge base

```rust
use laravel_rust_service_desk::{ArticleChanges, KbArticle, KbCategory, NewArticle, Visibility};

let network = KbCategory::make("Network", None, Visibility::Public).await?;
let mut article = KbArticle::write(NewArticle::new(network.id, "Reset your VPN", "Open the client..."), &bob).await?;
article.revise(ArticleChanges { content: Some("...".into()), ..Default::default() }, &bob, Some("clearer")).await?;
article.publish().await?;

KbArticle::search("vpn", false, 10).await?;          // published, public, most viewed first
article.feedback(true, Some(&ada), None, None).await?;
ticket.update_suggested_articles().await?;            // metadata.suggested_articles
article.link_ticket(&ticket).await?;
```

## Events

Listen with `#[laravel::event::listener]` to anything in `laravel_rust_service_desk::events`:

| Group | Events |
|---|---|
| Ticket lifecycle | `TicketCreated`, `TicketStatusChanged`, `TicketPriorityChanged`, `TicketClosed`, `TicketReopened`, `TicketTagsChanged` |
| Assignment | `TicketAssigned`, `TicketUnassigned` |
| Comments and files | `CommentAdded`, `AttachmentAdded`, `AttachmentRemoved` |
| SLA | `SlaApplied`, `SlaBreached`, `SlaNearBreach` |
| Catalog | `ServiceRequestCreated`, `ServiceRequestStatusChanged`, `ApprovalRequested`, `ApprovalDecisionMade` |
| Knowledge base | `ArticleCreated`, `ArticlePublished`, `ArticleFeedbackReceived` |

## Not in 0.1 yet

The PHP package has more than this core. These parts are planned for later releases:

- inbound email (IMAP and mail-provider webhooks) and email channels
- email notifications
- automation and escalation rules
- canned responses
- ticket satisfaction feedback
- the API ticket transport and the signed remote API

## Differences from the PHP package

- **Actors instead of morphs:** an `Actor` is a type label and id pair. Ids are stored as strings.
- **Renamed columns:**
  - comment `type` is `comment_type`, and form field `type` is `field_type`
  - history `created_at` is `logged_at`, and watcher `created_at` is `watched_at`
  - version `created_at` is `versioned_at`, and feedback `created_at` is `given_at`
- **Ticket SLA columns:** the SLA state lives only in `service_desk_ticket_sla`; the duplicated columns on tickets are gone.
- **SLA behavior the PHP package lacks:**
  - SLA is applied when a ticket opens
  - first response and resolution are recorded
  - resuming from a pause pushes due dates
- **Requests and articles:** service requests validate their form, and article slugs get a `-2`, `-3`... suffix instead of failing.
- **No soft deletes.** There is also no per-app query scope: filter on `app_key` yourself.
- **History is written by the operations themselves,** not by event listeners.

## Testing

```bash
cargo test
```

## License

The MIT License (MIT). See [LICENSE](LICENSE.md).
