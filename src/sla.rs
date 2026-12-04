//! Business hours, SLA policies, ticket clocks and breach checks.

use std::time::Duration;

use laravel::db::any;
use laravel::model::{create, update};
use laravel::time::Timestamp;
use laravel::time::civil::Date;
use laravel::time::tz::TimeZone;
use serde_json::Value;

use crate::events::{self, emit};
use crate::models::{
    BusinessHoursSchedule, BusinessHoursTimeSlot, Holiday, SlaPolicy, SlaTarget, Ticket, TicketSla,
};
use crate::{HistoryAction, SlaBreachType, TicketStatus, settings, tickets};

fn minutes_of(clock: &str) -> Option<i64> {
    let (hours, minutes) = clock.split_once(':')?;
    let minutes = minutes.get(..2).unwrap_or(minutes);
    Some(hours.parse::<i64>().ok()? * 60 + minutes.parse::<i64>().ok()?)
}

fn timezone(name: &str) -> laravel::Result<TimeZone> {
    if name.is_empty() || name.eq_ignore_ascii_case("UTC") {
        return Ok(TimeZone::UTC);
    }
    TimeZone::get(name)
        .map_err(|_| laravel::abort_with(500, format!("Unknown business hours timezone `{name}`.")))
}

/// A schedule loaded for date math: weekly slots and holidays in a timezone.
#[derive(Debug, Clone)]
pub struct BusinessCalendar {
    timezone: TimeZone,
    /// (day of week with Sunday = 0, start minute, end minute).
    slots: Vec<(i8, i64, i64)>,
    /// (date, recurring every year).
    holidays: Vec<(Date, bool)>,
}

impl BusinessCalendar {
    /// Build from plain values: `slots` are `(day_of_week, "HH:MM", "HH:MM")`, Sunday = 0.
    ///
    /// # Errors
    ///
    /// Fails for an unknown timezone.
    pub fn new(
        timezone_name: &str,
        slots: impl IntoIterator<Item = (i8, String, String)>,
        holidays: impl IntoIterator<Item = (Date, bool)>,
    ) -> laravel::Result<Self> {
        let mut slots: Vec<_> = slots
            .into_iter()
            .filter_map(|(day, start, end)| Some((day, minutes_of(&start)?, minutes_of(&end)?)))
            .filter(|(_, start, end)| start < end)
            .collect();
        slots.sort_unstable();
        Ok(Self {
            timezone: timezone(timezone_name)?,
            slots,
            holidays: holidays.into_iter().collect(),
        })
    }

    /// Load a schedule with its time slots and holidays.
    ///
    /// # Errors
    ///
    /// Fails when a query fails or the timezone is unknown.
    pub async fn load(schedule: &BusinessHoursSchedule) -> laravel::Result<Self> {
        let slots = BusinessHoursTimeSlot::query()
            .filter(BusinessHoursTimeSlot::schedule_id.eq(schedule.id))
            .get()
            .await?;
        let holidays = Holiday::query()
            .filter(Holiday::schedule_id.eq(schedule.id))
            .get()
            .await?;
        Self::new(
            &schedule.timezone,
            slots.into_iter().map(|s| {
                (
                    i8::try_from(s.day_of_week).unwrap_or(-1),
                    s.start_time,
                    s.end_time,
                )
            }),
            holidays.into_iter().map(|h| (h.date, h.is_recurring)),
        )
    }

    /// Whether `date` (in the schedule's timezone) is a holiday.
    #[must_use]
    pub fn is_holiday(&self, date: Date) -> bool {
        self.holidays.iter().any(|&(day, recurring)| {
            day == date || (recurring && day.month() == date.month() && day.day() == date.day())
        })
    }

    /// Whether `at` falls inside a time slot on a working day.
    ///
    /// # Errors
    ///
    /// Fails when the timezone can't represent `at`.
    pub fn is_business_hour(&self, at: Timestamp) -> laravel::Result<bool> {
        let local = at.to_zoned_datetime(self.timezone.clone());
        if self.is_holiday(local.date()) {
            return Ok(false);
        }
        let weekday = local.date().weekday().to_sunday_zero_offset();
        let minute = i64::from(local.hour()) * 60 + i64::from(local.minute());
        Ok(self
            .slots
            .iter()
            .any(|&(day, start, end)| day == weekday && start <= minute && minute < end))
    }

    /// `start` plus `minutes` of working time. Without slots it's plain wall-clock time.
    ///
    /// # Errors
    ///
    /// Fails when a year passes without any working minute (every day a holiday).
    pub fn due_date(&self, start: Timestamp, minutes: i64) -> laravel::Result<Timestamp> {
        let mut remaining = minutes.max(0) * 60;
        if self.slots.is_empty() || remaining == 0 {
            return Ok(Timestamp::from_second(start.as_second() + remaining)?);
        }
        let mut cursor = start.as_second();
        let mut date = start.to_zoned_datetime(self.timezone.clone()).date();
        let mut idle_days = 0;
        while idle_days <= 366 {
            let mut worked = false;
            if !self.is_holiday(date) {
                let weekday = date.weekday().to_sunday_zero_offset();
                // ponytail: slot times are offsets from local midnight, so a DST change inside a
                // slot shifts it by the jump; use whole-hour slots away from 02:00 if that matters.
                let midnight = date
                    .at(0, 0, 0, 0)
                    .to_zoned_datetime(self.timezone.clone())?
                    .timestamp()
                    .as_second();
                for &(_, start_minute, end_minute) in
                    self.slots.iter().filter(|(day, ..)| *day == weekday)
                {
                    let open = midnight + start_minute * 60;
                    let close = midnight + end_minute * 60;
                    let from = cursor.max(open);
                    if from >= close {
                        continue;
                    }
                    worked = true;
                    let available = close - from;
                    if remaining <= available {
                        return Ok(Timestamp::from_second(from + remaining)?);
                    }
                    remaining -= available;
                    cursor = close;
                }
            }
            idle_days = if worked { 0 } else { idle_days + 1 };
            date = date.tomorrow()?;
        }
        Err(laravel::abort_with(
            500,
            "The business hours schedule has no working time; cannot compute a due date.",
        ))
    }
}

/// The schedule a policy without one uses: `SERVICE_DESK_DEFAULT_SCHEDULE_ID`, else the active
/// default schedule.
async fn default_schedule() -> laravel::Result<Option<BusinessHoursSchedule>> {
    if let Some(id) = settings().default_schedule_id {
        return BusinessHoursSchedule::find(id).await;
    }
    BusinessHoursSchedule::query()
        .filter(
            BusinessHoursSchedule::is_active.eq(true) & BusinessHoursSchedule::is_default.eq(true),
        )
        .first()
        .await
}

/// `start` plus `minutes` of working time on `schedule` (or the default one; wall-clock time
/// when there is none).
///
/// # Errors
///
/// Fails when a query fails or the schedule has no working time.
pub async fn due_date(
    start: Timestamp,
    minutes: i64,
    schedule: Option<&BusinessHoursSchedule>,
) -> laravel::Result<Timestamp> {
    let fallback;
    let schedule = match schedule {
        Some(schedule) => Some(schedule),
        None => {
            fallback = default_schedule().await?;
            fallback.as_ref()
        }
    };
    match schedule {
        Some(schedule) => BusinessCalendar::load(schedule)
            .await?
            .due_date(start, minutes),
        None => Ok(Timestamp::from_second(
            start.as_second() + minutes.max(0) * 60,
        )?),
    }
}

fn listed(conditions: &Value, key: &str, matches: impl Fn(&Value) -> bool) -> bool {
    match conditions.get(key).and_then(Value::as_array) {
        Some(list) if !list.is_empty() => list.iter().any(matches),
        _ => true,
    }
}

fn same_id(value: &Value, id: i64) -> bool {
    value.as_i64() == Some(id) || value.as_str() == Some(id.to_string().as_str())
}

impl SlaPolicy {
    /// Whether this policy's `conditions` cover `ticket`.
    #[must_use]
    pub fn matches(&self, ticket: &Ticket) -> bool {
        let Some(conditions) = self.conditions.as_ref().map(|c| &c.0) else {
            return true;
        };
        listed(conditions, "department_ids", |v| {
            same_id(v, ticket.department_id)
        }) && listed(conditions, "category_ids", |v| {
            ticket.category_id.is_some_and(|id| same_id(v, id))
        }) && listed(conditions, "priorities", |v| {
            v.as_str() == Some(ticket.priority.as_str())
        }) && listed(conditions, "sources", |v| {
            v.as_str() == Some(ticket.source.as_str())
        })
    }

    /// The first active policy, by `sort_order`, whose conditions match `ticket`.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn matching(ticket: &Ticket) -> laravel::Result<Option<Self>> {
        Ok(Self::query()
            .filter(Self::is_active.eq(true))
            .order_by(Self::sort_order.asc())
            .order_by(Self::id.asc())
            .get()
            .await?
            .into_iter()
            .find(|policy| policy.matches(ticket)))
    }

    /// Set the minutes for one priority (`None` = no target for that clock).
    ///
    /// # Errors
    ///
    /// Fails when a write fails.
    pub async fn set_target(
        &self,
        priority: crate::TicketPriority,
        first_response: Option<i32>,
        next_response: Option<i32>,
        resolution: Option<i32>,
    ) -> laravel::Result<SlaTarget> {
        let existing = SlaTarget::query()
            .filter(
                SlaTarget::sla_policy_id.eq(self.id) & SlaTarget::priority.eq(priority.as_str()),
            )
            .first()
            .await?;
        if let Some(mut target) = existing {
            update!(target {
                first_response_time: first_response,
                next_response_time: next_response,
                resolution_time: resolution,
            })
            .await?;
            return Ok(target);
        }
        create!(SlaTarget {
            sla_policy_id: self.id,
            priority: priority.as_str().to_owned(),
            first_response_time: first_response,
            next_response_time: next_response,
            resolution_time: resolution,
        })
        .await
    }
}

/// Start the ticket's SLA clocks from now: `policy`, or the matching one. Returns `None` when SLA
/// is off, nothing matches or the policy has no target for the ticket's priority.
pub(crate) async fn apply(
    ticket: &mut Ticket,
    policy: Option<SlaPolicy>,
) -> laravel::Result<Option<TicketSla>> {
    if !settings().sla_enabled {
        return Ok(None);
    }
    let policy = match policy {
        Some(policy) => policy,
        None => match SlaPolicy::matching(ticket).await? {
            Some(policy) => policy,
            None => return Ok(None),
        },
    };
    let Some(target) = SlaTarget::query()
        .filter(
            SlaTarget::sla_policy_id.eq(policy.id)
                & SlaTarget::priority.eq(ticket.priority.clone()),
        )
        .first()
        .await?
    else {
        return Ok(None);
    };
    let schedule = match policy.business_hours_schedule_id {
        Some(id) => BusinessHoursSchedule::find(id).await?,
        None => None,
    };
    let now = Timestamp::now();
    let mut dues = [None; 3];
    for (due, minutes) in dues.iter_mut().zip([
        target.first_response_time,
        target.next_response_time,
        target.resolution_time,
    ]) {
        if let Some(minutes) = minutes {
            *due = Some(due_date(now, i64::from(minutes), schedule.as_ref()).await?);
        }
    }
    let [
        first_response_due_at,
        next_response_due_at,
        resolution_due_at,
    ] = dues;

    let sla = match TicketSla::query()
        .filter(TicketSla::ticket_id.eq(ticket.id))
        .first()
        .await?
    {
        Some(mut sla) => {
            update!(sla {
                sla_policy_id: policy.id,
                priority_at_assignment: ticket.priority.clone(),
                first_response_due_at,
                next_response_due_at,
                resolution_due_at,
            })
            .await?;
            sla
        }
        None => {
            create!(TicketSla {
                ticket_id: ticket.id,
                sla_policy_id: policy.id,
                priority_at_assignment: ticket.priority.clone(),
                first_response_due_at,
                next_response_due_at,
                resolution_due_at,
                first_responded_at: None,
                resolved_at: None,
                paused_at: None,
            })
            .await?
        }
    };
    update!(ticket {
        sla_policy_id: Some(policy.id),
    })
    .await?;
    tickets::log_system(
        ticket.id,
        HistoryAction::SlaApplied,
        format!("SLA policy {} applied.", policy.name),
    )
    .await?;
    emit(events::SlaApplied {
        ticket: ticket.clone(),
        sla: sla.clone(),
    })
    .await?;
    Ok(Some(sla))
}

async fn clocks(ticket_id: i64) -> laravel::Result<Option<TicketSla>> {
    TicketSla::query()
        .filter(TicketSla::ticket_id.eq(ticket_id))
        .first()
        .await
}

fn pauses(status: TicketStatus) -> bool {
    settings().pause_on_statuses.contains(&status)
}

fn later(at: Option<Timestamp>, minutes: i64) -> laravel::Result<Option<Timestamp>> {
    Ok(match at {
        Some(at) => Some(Timestamp::from_second(at.as_second() + minutes * 60)?),
        None => None,
    })
}

/// Pause the clocks entering a pause status (`on_hold` by default); leaving it pushes the open
/// due dates by the paused time. Reaching `resolved` stamps `resolved_at`; reopening clears it.
pub(crate) async fn track_status(
    ticket_id: i64,
    from: TicketStatus,
    to: TicketStatus,
) -> laravel::Result<()> {
    let Some(mut sla) = clocks(ticket_id).await? else {
        return Ok(());
    };
    let now = Timestamp::now();
    if pauses(to) && !pauses(from) && sla.paused_at.is_none() {
        update!(sla {
            paused_at: Some(now),
        })
        .await?;
    } else if pauses(from)
        && !pauses(to)
        && let Some(paused_at) = sla.paused_at
    {
        let minutes = (now.as_second() - paused_at.as_second()).max(0) / 60;
        let first_response_due_at = if sla.first_responded_at.is_none() {
            later(sla.first_response_due_at, minutes)?
        } else {
            sla.first_response_due_at
        };
        let next_response_due_at = later(sla.next_response_due_at, minutes)?;
        let resolution_due_at = later(sla.resolution_due_at, minutes)?;
        let paused_minutes = sla
            .paused_minutes
            .saturating_add(i32::try_from(minutes).unwrap_or(i32::MAX));
        update!(sla {
            paused_minutes,
            paused_at: None,
            first_response_due_at,
            next_response_due_at,
            resolution_due_at,
        })
        .await?;
    }
    if to == TicketStatus::Resolved && sla.resolved_at.is_none() {
        update!(sla {
            resolved_at: Some(now),
        })
        .await?;
    } else if to == TicketStatus::Open && sla.resolved_at.is_some() {
        update!(sla { resolved_at: None }).await?;
    }
    Ok(())
}

/// The first public reply from someone other than the requester stops the first-response clock.
pub(crate) async fn record_first_response(ticket_id: i64) -> laravel::Result<()> {
    if let Some(mut sla) = clocks(ticket_id).await?
        && sla.first_responded_at.is_none()
    {
        update!(sla {
            first_responded_at: Some(Timestamp::now()),
        })
        .await?;
    }
    Ok(())
}

/// One SLA clock that ran out (or is about to).
#[derive(Debug, Clone)]
pub struct Breach {
    pub ticket: Ticket,
    pub sla: TicketSla,
    pub kind: SlaBreachType,
    /// Minutes until the due date, for near breaches; 0 for breaches.
    pub minutes_remaining: i64,
}

/// Each clock's (kind, due, still running) for a ticket's SLA.
fn running(sla: &TicketSla) -> [(SlaBreachType, Option<Timestamp>, bool); 3] {
    [
        (
            SlaBreachType::FirstResponse,
            sla.first_response_due_at,
            !sla.first_response_breached && sla.first_responded_at.is_none(),
        ),
        (
            SlaBreachType::NextResponse,
            sla.next_response_due_at,
            !sla.next_response_breached,
        ),
        (
            SlaBreachType::Resolution,
            sla.resolution_due_at,
            !sla.resolution_breached && sla.resolved_at.is_none(),
        ),
    ]
}

/// Running clocks of open, unpaused tickets whose due date is before `until`.
async fn due_before(until: Timestamp) -> laravel::Result<Vec<(Ticket, TicketSla)>> {
    let slas = TicketSla::query()
        .filter(TicketSla::paused_at.is_null())
        .filter(any([
            TicketSla::first_response_breached.eq(false)
                & TicketSla::first_responded_at.is_null()
                & TicketSla::first_response_due_at.lt(until),
            TicketSla::next_response_breached.eq(false) & TicketSla::next_response_due_at.lt(until),
            TicketSla::resolution_breached.eq(false)
                & TicketSla::resolved_at.is_null()
                & TicketSla::resolution_due_at.lt(until),
        ]))
        .get()
        .await?;
    let mut found = Vec::with_capacity(slas.len());
    for sla in slas {
        if let Some(ticket) = Ticket::find(sla.ticket_id).await?
            && ticket.current_status().is_open()
        {
            found.push((ticket, sla));
        }
    }
    Ok(found)
}

/// Flag running clocks of open tickets whose due date passed, once each: history entry plus
/// [`SlaBreached`](events::SlaBreached). Paused tickets don't breach. `dry_run` only lists them.
///
/// # Errors
///
/// Fails when a query, a write or a listener fails.
pub async fn check_breaches(dry_run: bool) -> laravel::Result<Vec<Breach>> {
    let now = Timestamp::now();
    let mut breaches = Vec::new();
    for (ticket, mut sla) in due_before(now).await? {
        for (kind, due, live) in running(&sla) {
            if !live || due.is_none_or(|due| due >= now) {
                continue;
            }
            if !dry_run {
                match kind {
                    SlaBreachType::FirstResponse => {
                        update!(sla {
                            first_response_breached: true,
                        })
                        .await?;
                    }
                    SlaBreachType::NextResponse => {
                        update!(sla {
                            next_response_breached: true,
                        })
                        .await?;
                    }
                    SlaBreachType::Resolution => {
                        update!(sla {
                            resolution_breached: true,
                        })
                        .await?;
                    }
                }
                tickets::log_system(
                    ticket.id,
                    HistoryAction::SlaBreached,
                    format!("SLA {kind} target breached."),
                )
                .await?;
                emit(events::SlaBreached {
                    ticket: ticket.clone(),
                    sla: sla.clone(),
                    breach: kind,
                })
                .await?;
            }
            breaches.push(Breach {
                ticket: ticket.clone(),
                sla: sla.clone(),
                kind,
                minutes_remaining: 0,
            });
        }
    }
    Ok(breaches)
}

/// Running clocks due within `minutes` (default `SERVICE_DESK_NEAR_BREACH_MINUTES`, 30),
/// dispatching [`SlaNearBreach`](events::SlaNearBreach) unless `dry_run`. Nothing is stored, so
/// each run warns again.
///
/// # Errors
///
/// Fails when a query or a listener fails.
pub async fn check_near_breaches(
    minutes: Option<u64>,
    dry_run: bool,
) -> laravel::Result<Vec<Breach>> {
    let minutes = minutes.unwrap_or(settings().near_breach_minutes);
    let now = Timestamp::now();
    let until = now + Duration::from_secs(minutes * 60);
    let mut near = Vec::new();
    for (ticket, sla) in due_before(until).await? {
        for (kind, due, live) in running(&sla) {
            let Some(due) = due.filter(|due| live && *due > now && *due <= until) else {
                continue;
            };
            let minutes_remaining = (due.as_second() - now.as_second()) / 60;
            if !dry_run {
                emit(events::SlaNearBreach {
                    ticket: ticket.clone(),
                    sla: sla.clone(),
                    breach: kind,
                    minutes_remaining,
                })
                .await?;
            }
            near.push(Breach {
                ticket: ticket.clone(),
                sla: sla.clone(),
                kind,
                minutes_remaining,
            });
        }
    }
    Ok(near)
}

impl Ticket {
    /// This ticket's SLA clocks, when a policy applied.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn sla(&self) -> laravel::Result<Option<TicketSla>> {
        clocks(self.id).await
    }

    /// Start (or restart) the SLA clocks from now with `policy`, or the matching one.
    ///
    /// # Errors
    ///
    /// Fails when a query, a write or a listener fails.
    pub async fn apply_sla(
        &mut self,
        policy: Option<SlaPolicy>,
    ) -> laravel::Result<Option<TicketSla>> {
        apply(self, policy).await
    }
}

impl BusinessHoursSchedule {
    /// Create a schedule.
    ///
    /// # Errors
    ///
    /// Fails when the name is taken.
    pub async fn make(name: &str, timezone_name: &str, is_default: bool) -> laravel::Result<Self> {
        timezone(timezone_name)?;
        let mut schedule = create!(BusinessHoursSchedule {
            name: name.to_owned(),
            description: None,
            timezone: timezone_name.to_owned(),
        })
        .await?;
        if is_default {
            update!(schedule { is_default: true }).await?;
        }
        Ok(schedule)
    }

    /// Add a working window, e.g. `add_slot(1, "09:00", "18:00")` for Monday (Sunday = 0).
    ///
    /// # Errors
    ///
    /// `422` for a bad day or times; fails when the insert fails.
    pub async fn add_slot(
        &self,
        day_of_week: i32,
        start: &str,
        end: &str,
    ) -> laravel::Result<BusinessHoursTimeSlot> {
        let valid = (0..7).contains(&day_of_week)
            && matches!((minutes_of(start), minutes_of(end)), (Some(s), Some(e)) if s < e && e <= 1440);
        if !valid {
            return Err(laravel::abort_with(
                422,
                format!("Invalid time slot: day {day_of_week}, {start}-{end}."),
            ));
        }
        create!(BusinessHoursTimeSlot {
            schedule_id: self.id,
            day_of_week,
            start_time: start.to_owned(),
            end_time: end.to_owned(),
        })
        .await
    }

    /// Add a holiday; `recurring` repeats it every year on the same day.
    ///
    /// # Errors
    ///
    /// Fails when the date is already a holiday of this schedule.
    pub async fn add_holiday(
        &self,
        name: &str,
        date: Date,
        recurring: bool,
    ) -> laravel::Result<Holiday> {
        let mut holiday = create!(Holiday {
            schedule_id: self.id,
            name: name.to_owned(),
            date,
        })
        .await?;
        if recurring {
            update!(holiday { is_recurring: true }).await?;
        }
        Ok(holiday)
    }
}
