//! Events the service desk dispatches. Listen with `#[laravel::event::listener]`.

use crate::models::{
    KbArticle, KbArticleFeedback, ServiceRequest, ServiceRequestApproval, Ticket, TicketAttachment,
    TicketComment, TicketSla,
};
use crate::{Actor, ServiceRequestStatus, SlaBreachType, TicketPriority, TicketStatus};

pub(crate) async fn emit<E: Send + Sync + 'static>(event: E) -> laravel::Result<()> {
    laravel::event::dispatch(event).await
}

#[derive(Debug, Clone)]
pub struct TicketCreated {
    pub ticket: Ticket,
}

#[derive(Debug, Clone)]
pub struct TicketStatusChanged {
    pub ticket: Ticket,
    pub from: TicketStatus,
    pub to: TicketStatus,
    pub by: Option<Actor>,
}

#[derive(Debug, Clone)]
pub struct TicketPriorityChanged {
    pub ticket: Ticket,
    pub from: TicketPriority,
    pub to: TicketPriority,
    pub by: Option<Actor>,
}

#[derive(Debug, Clone)]
pub struct TicketAssigned {
    pub ticket: Ticket,
    pub operator: Actor,
    pub by: Option<Actor>,
}

#[derive(Debug, Clone)]
pub struct TicketUnassigned {
    pub ticket: Ticket,
    pub by: Option<Actor>,
}

#[derive(Debug, Clone)]
pub struct TicketClosed {
    pub ticket: Ticket,
    pub by: Option<Actor>,
}

#[derive(Debug, Clone)]
pub struct TicketReopened {
    pub ticket: Ticket,
    pub by: Option<Actor>,
}

#[derive(Debug, Clone)]
pub struct TicketTagsChanged {
    pub ticket: Ticket,
    pub added: Vec<i64>,
    pub removed: Vec<i64>,
}

#[derive(Debug, Clone)]
pub struct CommentAdded {
    pub ticket: Ticket,
    pub comment: TicketComment,
}

#[derive(Debug, Clone)]
pub struct AttachmentAdded {
    pub ticket: Ticket,
    pub attachment: TicketAttachment,
}

#[derive(Debug, Clone)]
pub struct AttachmentRemoved {
    pub ticket: Ticket,
    pub attachment: TicketAttachment,
    pub by: Option<Actor>,
}

#[derive(Debug, Clone)]
pub struct SlaApplied {
    pub ticket: Ticket,
    pub sla: TicketSla,
}

#[derive(Debug, Clone)]
pub struct SlaBreached {
    pub ticket: Ticket,
    pub sla: TicketSla,
    pub breach: SlaBreachType,
}

#[derive(Debug, Clone)]
pub struct SlaNearBreach {
    pub ticket: Ticket,
    pub sla: TicketSla,
    pub breach: SlaBreachType,
    pub minutes_remaining: i64,
}

#[derive(Debug, Clone)]
pub struct ServiceRequestCreated {
    pub request: ServiceRequest,
}

#[derive(Debug, Clone)]
pub struct ServiceRequestStatusChanged {
    pub request: ServiceRequest,
    pub from: ServiceRequestStatus,
    pub to: ServiceRequestStatus,
}

#[derive(Debug, Clone)]
pub struct ApprovalRequested {
    pub approval: ServiceRequestApproval,
}

#[derive(Debug, Clone)]
pub struct ApprovalDecisionMade {
    pub approval: ServiceRequestApproval,
}

#[derive(Debug, Clone)]
pub struct ArticleCreated {
    pub article: KbArticle,
}

#[derive(Debug, Clone)]
pub struct ArticlePublished {
    pub article: KbArticle,
}

#[derive(Debug, Clone)]
pub struct ArticleFeedbackReceived {
    pub article: KbArticle,
    pub feedback: KbArticleFeedback,
}
