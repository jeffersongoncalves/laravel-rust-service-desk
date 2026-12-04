//! Knowledge base: categories, versioned articles, feedback, search and ticket deflection.

use laravel::db::{Builder, Json};
use laravel::model::{create, update};
use laravel::str::Str;
use laravel::time::Timestamp;
use serde_json::{Map, Value, json};

use crate::events::{self, emit};
use crate::models::{
    KbArticle, KbArticleFeedback, KbArticleTicket, KbArticleVersion, KbCategory, Tag, Ticket,
};
use crate::tickets::{ARTICLE, log_system, sync_taggables, tags_of};
use crate::{Actor, ArticleStatus, HistoryAction, Visibility, settings};

impl KbCategory {
    /// Create a knowledge base category; the slug comes from the name.
    ///
    /// # Errors
    ///
    /// Fails when the slug is taken.
    pub async fn make(
        name: &str,
        parent_id: Option<i64>,
        visibility: Visibility,
    ) -> laravel::Result<Self> {
        create!(KbCategory {
            parent_id,
            name: name.to_owned(),
            slug: name.slug(),
            description: None,
            icon: None,
            visibility: visibility.as_str().to_owned(),
        })
        .await
    }

    /// Published articles in this category, most viewed first.
    pub fn articles(&self) -> Builder<KbArticle> {
        KbArticle::published()
            .filter(KbArticle::category_id.eq(self.id))
            .order_by(KbArticle::view_count.desc())
    }
}

/// What a new article needs. Start with [`NewArticle::new`] and set the rest.
#[derive(Debug, Clone)]
pub struct NewArticle {
    pub category_id: i64,
    pub title: String,
    pub content: String,
    pub excerpt: Option<String>,
    /// `Public` (default) or `Internal` (operators only).
    pub visibility: Visibility,
    pub seo_title: Option<String>,
    pub seo_description: Option<String>,
}

impl NewArticle {
    #[must_use]
    pub fn new(category_id: i64, title: impl Into<String>, content: impl Into<String>) -> Self {
        Self {
            category_id,
            title: title.into(),
            content: content.into(),
            excerpt: None,
            visibility: Visibility::Public,
            seo_title: None,
            seo_description: None,
        }
    }
}

/// Changes for [`KbArticle::revise`]; `None` keeps the current value.
#[derive(Debug, Clone, Default)]
pub struct ArticleChanges {
    pub title: Option<String>,
    pub content: Option<String>,
    pub excerpt: Option<String>,
}

async fn unique_slug(title: &str) -> laravel::Result<String> {
    let base = title.slug();
    let mut slug = base.clone();
    let mut n = 2;
    while KbArticle::query()
        .filter(KbArticle::slug.eq(slug.clone()))
        .exists()
        .await?
    {
        slug = format!("{base}-{n}");
        n += 1;
    }
    Ok(slug)
}

impl KbArticle {
    /// Write a draft (version 1). The slug comes from the title, suffixed `-2`, `-3`... when taken.
    ///
    /// # Errors
    ///
    /// Fails when the category doesn't exist or a write or listener fails.
    pub async fn write(new: NewArticle, author: &Actor) -> laravel::Result<Self> {
        let article = create!(KbArticle {
            uuid: laravel::str::uuid().to_string(),
            category_id: new.category_id,
            slug: unique_slug(&new.title).await?,
            title: new.title,
            content: new.content,
            excerpt: new.excerpt,
            author_type: author.kind.clone(),
            author_id: author.id.clone(),
            status: ArticleStatus::Draft.as_str().to_owned(),
            visibility: new.visibility.as_str().to_owned(),
            seo_title: new.seo_title,
            seo_description: new.seo_description,
            published_at: None,
            metadata: Some(Json(json!({ "author": author.snapshot() }))),
        })
        .await?;
        article.snapshot(1, author, Some("Initial version")).await?;
        emit(events::ArticleCreated {
            article: article.clone(),
        })
        .await?;
        Ok(article)
    }

    async fn snapshot(
        &self,
        version_number: i32,
        editor: &Actor,
        notes: Option<&str>,
    ) -> laravel::Result<KbArticleVersion> {
        create!(KbArticleVersion {
            article_id: self.id,
            version_number,
            title: self.title.clone(),
            content: self.content.clone(),
            excerpt: self.excerpt.clone(),
            editor_type: editor.kind.clone(),
            editor_id: editor.id.clone(),
            change_notes: notes.map(str::to_owned),
            versioned_at: Timestamp::now(),
        })
        .await
    }

    /// Edit the article. With versioning on (`SERVICE_DESK_KB_VERSIONING`, default true) the new
    /// text is saved as the next version.
    ///
    /// # Errors
    ///
    /// Fails when a write fails.
    pub async fn revise(
        &mut self,
        changes: ArticleChanges,
        editor: &Actor,
        notes: Option<&str>,
    ) -> laravel::Result<()> {
        update!(self {
            title: changes.title.unwrap_or_else(|| self.title.clone()),
            content: changes.content.unwrap_or_else(|| self.content.clone()),
            excerpt: changes.excerpt.or_else(|| self.excerpt.clone()),
        })
        .await?;
        if settings().kb_versioning {
            let version = self.current_version + 1;
            self.snapshot(version, editor, notes).await?;
            update!(self {
                current_version: version,
            })
            .await?;
        }
        Ok(())
    }

    /// Versions, oldest first.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn versions(&self) -> laravel::Result<Vec<KbArticleVersion>> {
        KbArticleVersion::query()
            .filter(KbArticleVersion::article_id.eq(self.id))
            .order_by(KbArticleVersion::version_number.asc())
            .get()
            .await
    }

    #[must_use]
    pub fn current_status(&self) -> ArticleStatus {
        self.status.parse().unwrap_or(ArticleStatus::Draft)
    }

    /// # Errors
    ///
    /// Fails when a write or listener fails.
    pub async fn publish(&mut self) -> laravel::Result<()> {
        update!(self {
            status: ArticleStatus::Published.as_str().to_owned(),
            published_at: Some(Timestamp::now()),
        })
        .await?;
        emit(events::ArticlePublished {
            article: self.clone(),
        })
        .await
    }

    /// # Errors
    ///
    /// Fails when the write fails.
    pub async fn archive(&mut self) -> laravel::Result<()> {
        update!(self {
            status: ArticleStatus::Archived.as_str().to_owned(),
        })
        .await?;
        Ok(())
    }

    /// Count a view.
    ///
    /// # Errors
    ///
    /// Fails when the write fails.
    pub async fn record_view(&mut self) -> laravel::Result<()> {
        // ponytail: read-modify-write, two concurrent views can count once; fine for a popularity sort.
        let views = self.view_count + 1;
        update!(self { view_count: views }).await?;
        Ok(())
    }

    /// Record "was this helpful?" and bump the matching counter.
    ///
    /// # Errors
    ///
    /// Fails when a write or listener fails.
    pub async fn feedback(
        &mut self,
        helpful: bool,
        user: Option<&Actor>,
        comment: Option<&str>,
        ip_address: Option<&str>,
    ) -> laravel::Result<KbArticleFeedback> {
        let feedback = create!(KbArticleFeedback {
            article_id: self.id,
            user_type: user.map(|u| u.kind.clone()),
            user_id: user.map(|u| u.id.clone()),
            is_helpful: helpful,
            comment: comment.map(str::to_owned),
            ip_address: ip_address.map(str::to_owned),
            given_at: Timestamp::now(),
        })
        .await?;
        if helpful {
            let count = self.helpful_count + 1;
            update!(self {
                helpful_count: count,
            })
            .await?;
        } else {
            let count = self.not_helpful_count + 1;
            update!(self {
                not_helpful_count: count,
            })
            .await?;
        }
        emit(events::ArticleFeedbackReceived {
            article: self.clone(),
            feedback: feedback.clone(),
        })
        .await?;
        Ok(feedback)
    }

    /// Published articles.
    pub fn published() -> Builder<Self> {
        Self::query().filter(Self::status.eq(ArticleStatus::Published.as_str()))
    }

    /// Published articles whose title or content contains `text`, most viewed first. `internal`
    /// also searches internal articles.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn search(text: &str, internal: bool, limit: u64) -> laravel::Result<Vec<Self>> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(Vec::new());
        }
        let mut query = Self::published().filter(laravel::db::any([
            Self::title.contains(text),
            Self::content.contains(text),
        ]));
        if !internal {
            query = query.filter(Self::visibility.eq(Visibility::Public.as_str()));
        }
        query
            .order_by(Self::view_count.desc())
            .limit(limit)
            .get()
            .await
    }

    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn find_by_slug(slug: &str) -> laravel::Result<Option<Self>> {
        Self::query().filter(Self::slug.eq(slug)).first().await
    }

    /// Link the article to `ticket` (no-op when linked), logged on the ticket.
    ///
    /// # Errors
    ///
    /// Fails when a write fails.
    pub async fn link_ticket(&self, ticket: &Ticket) -> laravel::Result<()> {
        let linked = KbArticleTicket::query()
            .filter(
                KbArticleTicket::article_id.eq(self.id) & KbArticleTicket::ticket_id.eq(ticket.id),
            )
            .exists()
            .await?;
        if linked {
            return Ok(());
        }
        create!(KbArticleTicket {
            article_id: self.id,
            ticket_id: ticket.id,
            linked_at: Timestamp::now(),
        })
        .await?;
        log_system(
            ticket.id,
            HistoryAction::ArticleLinked,
            format!("Article {} linked.", self.slug),
        )
        .await
    }

    /// Replace the article's tags.
    ///
    /// # Errors
    ///
    /// Fails when a query or write fails.
    pub async fn sync_tags(&self, tag_ids: &[i64]) -> laravel::Result<()> {
        sync_taggables(ARTICLE, self.id, tag_ids).await?;
        Ok(())
    }

    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn tags(&self) -> laravel::Result<Vec<Tag>> {
        tags_of(ARTICLE, self.id).await
    }
}

impl Ticket {
    /// Public articles matching the ticket's title, to show before an operator answers. Empty
    /// when the knowledge base is off.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn suggested_articles(&self, limit: u64) -> laravel::Result<Vec<KbArticle>> {
        if !settings().kb_enabled {
            return Ok(Vec::new());
        }
        KbArticle::search(&self.title, false, limit).await
    }

    /// Store the suggestions' ids under `metadata.suggested_articles`.
    ///
    /// # Errors
    ///
    /// Fails when the query or the write fails.
    pub async fn update_suggested_articles(&mut self) -> laravel::Result<Vec<i64>> {
        let ids: Vec<i64> = self
            .suggested_articles(5)
            .await?
            .into_iter()
            .map(|a| a.id)
            .collect();
        let mut metadata = match self.metadata.as_ref().map(|m| m.0.clone()) {
            Some(Value::Object(map)) => map,
            _ => Map::new(),
        };
        metadata.insert("suggested_articles".into(), json!(ids));
        update!(self {
            metadata: Some(Json(Value::Object(metadata))),
        })
        .await?;
        Ok(ids)
    }

    /// Articles linked to this ticket.
    ///
    /// # Errors
    ///
    /// Fails when the query fails.
    pub async fn linked_articles(&self) -> laravel::Result<Vec<KbArticle>> {
        let ids: Vec<i64> = KbArticleTicket::query()
            .filter(KbArticleTicket::ticket_id.eq(self.id))
            .get()
            .await?
            .into_iter()
            .map(|l| l.article_id)
            .collect();
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        KbArticle::query()
            .filter(KbArticle::id.is_in(ids))
            .get()
            .await
    }
}
