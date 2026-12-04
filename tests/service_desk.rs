use std::time::Duration;

use laravel::config::Env;
use laravel::db::Json;
use laravel::model::{create, update};
use laravel::testing::prelude::*;
use laravel::time::Timestamp;
use laravel::time::civil::date;
use laravel_rust_service_desk::events::{
    ApprovalDecisionMade, ApprovalRequested, ArticleFeedbackReceived, ServiceRequestCreated,
    SlaApplied, SlaBreached, SlaNearBreach, TicketReopened, TicketTagsChanged,
};
use laravel_rust_service_desk::{
    Actor, ArticleChanges, ArticleStatus, BusinessCalendar, Department, FormFieldType,
    HistoryAction, KbArticle, KbCategory, NewArticle, NewFormField, NewService, NewTicket, Service,
    ServiceCategory, ServiceDeskServiceProvider, ServiceRequest, ServiceRequestStatus,
    SlaBreachType, SlaPolicy, Tag, Ticket, TicketPriority, TicketStatus, Visibility,
    check_breaches, check_near_breaches, close_stale,
};
use serde_json::json;

fn app(db: &str) -> Application {
    Application::configure()
        .replace_env(Env::from_iter([
            ("APP_ENV", "testing"),
            (
                "APP_KEY",
                "base64:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=",
            ),
            ("DB_CONNECTION", "primary"),
            (
                "DATABASE_URL",
                &format!("sqlite://target/service-desk-{db}.sqlite?mode=rwc"),
            ),
            ("SERVICE_DESK_APP_KEY", "intranet"),
        ]))
        .with_providers(|providers| {
            providers.add(ServiceDeskServiceProvider);
        })
        .refresh_database()
        .create()
}

fn ada() -> Actor {
    Actor::new("User", 1).named("Ada", Some("ada@acme.com".into()))
}

fn bob() -> Actor {
    Actor::new("Operator", 7).named("Bob", None)
}

async fn policy(name: &str, conditions: Option<serde_json::Value>, minutes: i32) -> SlaPolicy {
    let policy = create!(SlaPolicy {
        name: name.to_owned(),
        description: None,
        business_hours_schedule_id: None,
        conditions: conditions.map(Json),
    })
    .await
    .unwrap();
    for priority in TicketPriority::ALL {
        policy
            .set_target(
                *priority,
                Some(minutes),
                Some(minutes * 2),
                Some(minutes * 4),
            )
            .await
            .unwrap();
    }
    policy
}

#[tokio::test]
async fn a_ticket_goes_through_its_life() -> laravel::Result<()> {
    app("life")
        .scope(async || {
            let events = laravel::event::fake();
            let it = Department::make("IT Support", None).await?;
            it.add_operator(&bob(), "agent").await?;

            let mut general = policy("General", None, 600).await;
            update!(general { sort_order: 2 }).await?;
            let urgent = policy(
                "High in IT",
                Some(json!({ "department_ids": [it.id], "priorities": ["high"] })),
                60,
            )
            .await;

            let mut new = NewTicket::new(it.id, "VPN down", "Can't connect");
            new.priority = Some(TicketPriority::High);
            let mut ticket = Ticket::open(&ada(), new).await?;
            assert_eq!(ticket.reference_number, format!("SD-{:05}", ticket.id));
            assert_eq!(ticket.app_key.as_deref(), Some("intranet"));
            assert_eq!(
                ticket.sla_policy_id,
                Some(urgent.id),
                "first matching policy"
            );
            let sla = ticket.sla().await?.unwrap();
            let start = sla.created_at.as_second();
            assert!((sla.first_response_due_at.unwrap().as_second() - start - 3600).abs() <= 2);
            events.assert_dispatched::<SlaApplied>();

            // Requesters can't move their ticket along; only close or reopen it.
            let refused = ticket
                .change_status(TicketStatus::InProgress, Some(&ada()))
                .await;
            assert!(refused.is_err());

            ticket.reply(&ada(), "Any news?").await?;
            assert!(ticket.sla().await?.unwrap().first_responded_at.is_none());
            ticket.note(&bob(), "Checking the gateway").await?;
            ticket.reply(&bob(), "Restarted it").await?;
            assert!(ticket.sla().await?.unwrap().first_responded_at.is_some());
            assert_eq!(ticket.comments(false).await?.len(), 2);

            // On hold pauses the clocks; leaving it clears the pause.
            ticket
                .change_status(TicketStatus::OnHold, Some(&bob()))
                .await?;
            assert!(ticket.sla().await?.unwrap().paused_at.is_some());
            ticket
                .change_status(TicketStatus::InProgress, Some(&bob()))
                .await?;
            assert!(ticket.sla().await?.unwrap().paused_at.is_none());
            ticket
                .change_status(TicketStatus::Resolved, Some(&bob()))
                .await?;
            assert!(ticket.sla().await?.unwrap().resolved_at.is_some());

            ticket.close(Some(&ada())).await?;
            ticket.reopen(Some(&ada())).await?;
            events.assert_dispatched::<TicketReopened>();

            let vpn = Tag::make("VPN", Some("#FF5733")).await?;
            let network = Tag::make("Network", None).await?;
            ticket
                .sync_tags(&[vpn.id, network.id], Some(&bob()))
                .await?;
            ticket.sync_tags(&[vpn.id], Some(&bob())).await?;
            ticket.sync_tags(&[vpn.id], Some(&bob())).await?;
            assert_eq!(ticket.tags().await?.len(), 1);
            events.assert_dispatched_times::<TicketTagsChanged>(2);

            let actions: Vec<String> = ticket
                .history()
                .await?
                .into_iter()
                .map(|h| h.action)
                .collect();
            for action in [
                HistoryAction::Created,
                HistoryAction::SlaApplied,
                HistoryAction::CommentAdded,
                HistoryAction::StatusChanged,
                HistoryAction::Closed,
                HistoryAction::Reopened,
                HistoryAction::TagsChanged,
            ] {
                assert!(
                    actions.iter().any(|a| a == action.as_str()),
                    "{action} logged"
                );
            }
            assert_eq!(Ticket::search("VPN").count().await?, 1);
            assert_eq!(Ticket::search("100%").count().await?, 0);
            Ok(())
        })
        .await
}

#[tokio::test]
async fn breaches_are_flagged_once_and_near_breaches_warn() -> laravel::Result<()> {
    app("breaches")
        .scope(async || {
            let events = laravel::event::fake();
            let it = Department::make("IT", None).await?;
            policy("General", None, 30).await;
            let mut ticket =
                Ticket::open(&ada(), NewTicket::new(it.id, "Down", "Site is down")).await?;
            let mut sla = ticket.sla().await?.unwrap();
            let now = Timestamp::now();
            update!(sla {
                first_response_due_at: Some(now - Duration::from_secs(60)),
                next_response_due_at: Some(now + Duration::from_secs(600)),
                resolution_due_at: Some(now + Duration::from_secs(7200)),
            })
            .await?;

            assert_eq!(check_breaches(true).await?.len(), 1);
            let breaches = check_breaches(false).await?;
            assert_eq!(breaches[0].kind, SlaBreachType::FirstResponse);
            assert!(check_breaches(false).await?.is_empty(), "flagged once");
            events.assert_dispatched_times::<SlaBreached>(1);

            let near = check_near_breaches(Some(30), false).await?;
            assert_eq!(near.len(), 1);
            assert_eq!(near[0].kind, SlaBreachType::NextResponse);
            assert!((9..=10).contains(&near[0].minutes_remaining));
            events.assert_dispatched::<SlaNearBreach>();

            ticket.change_status(TicketStatus::Resolved, None).await?;
            assert!(
                check_near_breaches(Some(30), true).await?.is_empty(),
                "resolved tickets don't warn"
            );
            tokio::time::sleep(Duration::from_millis(1100)).await;
            let closed = close_stale(0, TicketStatus::Resolved, false).await?;
            assert_eq!(closed[0].current_status(), TicketStatus::Closed);
            Ok(())
        })
        .await
}

#[tokio::test]
async fn service_requests_validate_open_tickets_and_go_through_approval() -> laravel::Result<()> {
    app("catalog")
        .scope(async || {
            let events = laravel::event::fake();
            let it = Department::make("IT", None).await?;
            let hardware = ServiceCategory::make("Hardware", None, Visibility::Public).await?;
            ServiceCategory::make("Secret", None, Visibility::Internal).await?;
            assert_eq!(ServiceCategory::visible(false).count().await?, 1);
            assert_eq!(ServiceCategory::visible(true).count().await?, 2);

            let mut new = NewService::new(hardware.id, "New Laptop");
            new.department_id = Some(it.id);
            new.requires_approval = true;
            new.default_priority = TicketPriority::High;
            let laptop = Service::make(new).await?;
            laptop
                .add_field(
                    NewFormField::new("model", "Model", FormFieldType::Select)
                        .required()
                        .options(["Air", "Pro"]),
                )
                .await?;
            laptop
                .add_field(NewFormField::new("cc", "CC", FormFieldType::Email))
                .await?;
            assert_eq!(hardware.services().await?.len(), 1);

            let bad = ServiceRequest::submit(
                &laptop,
                &ada(),
                json!({ "model": "Max", "cc": "nope" }),
                None,
            )
            .await;
            let message = bad.unwrap_err().to_string();
            assert!(
                message.contains("Model is invalid") && message.contains("CC is invalid"),
                "{message}"
            );
            assert!(
                ServiceRequest::submit(&laptop, &ada(), json!({}), None)
                    .await
                    .is_err()
            );

            let mut request = ServiceRequest::submit(
                &laptop,
                &ada(),
                json!({ "model": "Pro" }),
                Some("For the new hire"),
            )
            .await?;
            assert_eq!(request.current_status(), ServiceRequestStatus::Pending);
            let ticket = request.ticket().await?.unwrap();
            assert_eq!(ticket.source, "service_request");
            assert_eq!(ticket.current_priority(), TicketPriority::High);
            assert_eq!(ticket.description, "For the new hire");
            events
                .assert_dispatched::<ServiceRequestCreated>()
                .assert_dispatched_times::<ApprovalRequested>(1);

            // Two steps: approving the first requests the second; the last approves the request.
            request.add_approval_step(2).await?;
            events.assert_dispatched_times::<ApprovalRequested>(1);
            let mut first = request.next_pending_approval().await?.unwrap();
            request = first.decide(&bob(), true, Some("ok")).await?;
            assert_eq!(request.current_status(), ServiceRequestStatus::Pending);
            events.assert_dispatched_times::<ApprovalRequested>(2);
            assert!(
                first.decide(&bob(), true, None).await.is_err(),
                "decided once"
            );
            let mut second = request.next_pending_approval().await?.unwrap();
            request = second.decide(&bob(), true, None).await?;
            assert_eq!(request.current_status(), ServiceRequestStatus::Approved);
            events.assert_dispatched_times::<ApprovalDecisionMade>(2);

            let other =
                ServiceRequest::submit(&laptop, &ada(), json!({ "model": "Air" }), None).await?;
            let mut step = other.next_pending_approval().await?.unwrap();
            let other = step.decide(&bob(), false, Some("budget")).await?;
            assert_eq!(other.current_status(), ServiceRequestStatus::Rejected);
            assert_eq!(ServiceRequest::requested_by(&ada()).count().await?, 2);
            Ok(())
        })
        .await
}

#[tokio::test]
async fn knowledge_base_articles_are_versioned_searched_and_suggested() -> laravel::Result<()> {
    app("kb")
        .scope(async || {
            let events = laravel::event::fake();
            let category = KbCategory::make("Network", None, Visibility::Public).await?;
            let mut article = KbArticle::write(
                NewArticle::new(category.id, "Reset your VPN", "Open the client and..."),
                &bob(),
            )
            .await?;
            let twin = KbArticle::write(
                NewArticle::new(category.id, "Reset your VPN", "Draft"),
                &bob(),
            )
            .await?;
            assert_eq!(twin.slug, "reset-your-vpn-2");
            let mut internal = NewArticle::new(category.id, "VPN gateway runbook", "ssh to...");
            internal.visibility = Visibility::Internal;
            let mut runbook = KbArticle::write(internal, &bob()).await?;
            runbook.publish().await?;

            article
                .revise(
                    ArticleChanges {
                        content: Some("Open the VPN client, then...".into()),
                        ..Default::default()
                    },
                    &bob(),
                    Some("clearer"),
                )
                .await?;
            assert_eq!(article.current_version, 2);
            assert_eq!(article.versions().await?.len(), 2);
            assert!(
                KbArticle::search("VPN", false, 10).await?.is_empty(),
                "drafts aren't found"
            );

            article.publish().await?;
            assert_eq!(article.current_status(), ArticleStatus::Published);
            article.record_view().await?;
            assert_eq!(KbArticle::search("vpn", false, 10).await?.len(), 1);
            assert_eq!(KbArticle::search("VPN", true, 10).await?.len(), 2);

            article
                .feedback(true, Some(&ada()), None, Some("10.0.0.1"))
                .await?;
            article
                .feedback(false, None, Some("outdated"), None)
                .await?;
            assert_eq!((article.helpful_count, article.not_helpful_count), (1, 1));
            events.assert_dispatched_times::<ArticleFeedbackReceived>(2);

            let it = Department::make("IT", None).await?;
            let mut ticket = Ticket::open(&ada(), NewTicket::new(it.id, "VPN", "Broken")).await?;
            assert_eq!(ticket.update_suggested_articles().await?, vec![article.id]);
            article.link_ticket(&ticket).await?;
            article.link_ticket(&ticket).await?;
            assert_eq!(ticket.linked_articles().await?.len(), 1);
            Ok(())
        })
        .await
}

#[test]
fn business_minutes_skip_closed_hours_and_holidays() -> laravel::Result<()> {
    let week = (1..=5).map(|day| (day, "09:00".to_owned(), "18:00".to_owned()));
    // 2024-01-08 (Monday) is a holiday; 2024-12-25 recurs from a 2020 date.
    let calendar = BusinessCalendar::new(
        "UTC",
        week,
        [(date(2024, 1, 8), false), (date(2020, 12, 25), true)],
    )?;
    // Friday 17:00: one hour left, Monday is off, the second hour is Tuesday 09:00-10:00.
    let friday: Timestamp = "2024-01-05T17:00:00Z".parse()?;
    assert_eq!(
        calendar.due_date(friday, 120)?,
        "2024-01-09T10:00:00Z".parse::<Timestamp>()?
    );
    assert!(calendar.is_holiday(date(2024, 12, 25)));
    assert!(calendar.is_business_hour("2024-01-09T12:00:00Z".parse()?)?);
    assert!(!calendar.is_business_hour("2024-01-08T12:00:00Z".parse()?)?);

    let wall = BusinessCalendar::new("UTC", [], [])?;
    assert_eq!(
        wall.due_date(friday, 120)?,
        "2024-01-05T19:00:00Z".parse::<Timestamp>()?
    );
    assert!(BusinessCalendar::new("Mars/Olympus", [], []).is_err());
    Ok(())
}
