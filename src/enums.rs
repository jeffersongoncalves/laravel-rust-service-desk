//! The service desk's enums, stored as their string values.

use std::fmt;
use std::str::FromStr;

macro_rules! string_enum {
    ($(#[$meta:meta])* $name:ident { $($variant:ident => $value:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name { $($variant),+ }

        impl $name {
            pub const ALL: &[Self] = &[$(Self::$variant),+];

            #[must_use]
            pub const fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $value),+ }
            }
        }

        impl FromStr for $name {
            type Err = laravel::Error;

            fn from_str(value: &str) -> laravel::Result<Self> {
                match value {
                    $($value => Ok(Self::$variant),)+
                    other => Err(laravel::abort_with(
                        422,
                        format!("Unknown {} `{other}`.", stringify!($name)),
                    )),
                }
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }
    };
}

string_enum!(
    /// Where a ticket is in its life.
    TicketStatus {
        Open => "open",
        Pending => "pending",
        InProgress => "in_progress",
        OnHold => "on_hold",
        Resolved => "resolved",
        Closed => "closed",
    }
);

string_enum!(
    TicketPriority {
        Low => "low",
        Medium => "medium",
        High => "high",
        Urgent => "urgent",
    }
);

string_enum!(
    /// `Note` is internal (operators only); `System` has no author.
    CommentType {
        Reply => "reply",
        Note => "note",
        System => "system",
    }
);

string_enum!(
    HistoryAction {
        Created => "created",
        StatusChanged => "status_changed",
        PriorityChanged => "priority_changed",
        Assigned => "assigned",
        Unassigned => "unassigned",
        CommentAdded => "comment_added",
        AttachmentAdded => "attachment_added",
        AttachmentRemoved => "attachment_removed",
        Closed => "closed",
        Reopened => "reopened",
        TagsChanged => "tags_changed",
        SlaApplied => "sla_applied",
        SlaBreached => "sla_breached",
        ServiceRequestLinked => "service_request_linked",
        ArticleLinked => "article_linked",
    }
);

string_enum!(
    /// Which SLA clock ran out.
    SlaBreachType {
        FirstResponse => "first_response",
        NextResponse => "next_response",
        Resolution => "resolution",
    }
);

string_enum!(
    ServiceRequestStatus {
        Pending => "pending",
        Approved => "approved",
        Rejected => "rejected",
        InProgress => "in_progress",
        Fulfilled => "fulfilled",
        Cancelled => "cancelled",
    }
);

string_enum!(
    ApprovalStatus {
        Pending => "pending",
        Approved => "approved",
        Rejected => "rejected",
    }
);

string_enum!(
    /// A service form field's input type.
    FormFieldType {
        Text => "text",
        Textarea => "textarea",
        Select => "select",
        Checkbox => "checkbox",
        Radio => "radio",
        Date => "date",
        DateTime => "datetime",
        File => "file",
        Number => "number",
        Email => "email",
        Url => "url",
        Tel => "tel",
        Toggle => "toggle",
    }
);

string_enum!(
    ArticleStatus {
        Draft => "draft",
        Published => "published",
        Archived => "archived",
    }
);

string_enum!(
    /// Who sees a catalog entry or a knowledge base article. `Draft` hides a catalog entry.
    Visibility {
        Public => "public",
        Internal => "internal",
        Draft => "draft",
    }
);

impl TicketStatus {
    /// The statuses this one may move to. `Closed` → `Open` only when reopening is allowed.
    #[must_use]
    pub fn allowed_transitions(self, allow_reopen: bool) -> &'static [Self] {
        use TicketStatus::{Closed, InProgress, OnHold, Open, Pending, Resolved};
        match self {
            Open => &[Pending, InProgress, OnHold, Resolved, Closed],
            Pending => &[Open, InProgress, OnHold, Resolved, Closed],
            InProgress => &[Pending, OnHold, Resolved, Closed],
            OnHold => &[Open, Pending, InProgress, Resolved, Closed],
            Resolved => &[Open, Closed],
            Closed if allow_reopen => &[Open],
            Closed => &[],
        }
    }

    #[must_use]
    pub fn can_transition_to(self, to: Self, allow_reopen: bool) -> bool {
        self.allowed_transitions(allow_reopen).contains(&to)
    }

    /// `Resolved` and `Closed` are done; everything else is still being worked.
    #[must_use]
    pub const fn is_open(self) -> bool {
        !matches!(self, Self::Resolved | Self::Closed)
    }
}

impl TicketPriority {
    /// 1 (low) to 4 (urgent), for sorting.
    #[must_use]
    pub const fn weight(self) -> u8 {
        match self {
            Self::Low => 1,
            Self::Medium => 2,
            Self::High => 3,
            Self::Urgent => 4,
        }
    }
}
