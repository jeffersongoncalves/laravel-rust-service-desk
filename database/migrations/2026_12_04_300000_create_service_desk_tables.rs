use laravel::db::AnyTransaction;

pub async fn migrate(tx: &mut AnyTransaction<'_>) -> laravel::Result<()> {
    tx.schema()
        .create("service_desk_departments", |table| {
            table.id();
            table.string("name").unique();
            table.string("slug").unique();
            table.text("description").nullable();
            table.string("email").nullable();
            table.boolean("is_active").default(true);
            table.integer("sort_order").default(0);
            table.timestamps();
        })
        .await?;

    // Actors (requesters, operators, authors) are `kind` + `id` strings: any user model, any key type.
    tx.schema()
        .create("service_desk_department_operator", |table| {
            table.id();
            table
                .foreign_id("department_id")
                .references("service_desk_departments")
                .cascade_on_delete();
            table.string("operator_type");
            table.string("operator_id");
            table.string("role").length(32).default("operator");
            table.boolean("email_notifications").default(true);
            table.timestamps();
            table.unique(["department_id", "operator_type", "operator_id"]);
            table.index(["operator_type", "operator_id"]);
        })
        .await?;

    tx.schema()
        .create("service_desk_categories", |table| {
            table.id();
            table
                .foreign_id("department_id")
                .references("service_desk_departments")
                .cascade_on_delete();
            table.big_integer("parent_id").nullable();
            table.string("name");
            table.string("slug");
            table.text("description").nullable();
            table.boolean("is_active").default(true);
            table.integer("sort_order").default(0);
            table.timestamps();
            table.unique(["department_id", "slug"]);
        })
        .await?;

    tx.schema()
        .create("service_desk_business_hours_schedules", |table| {
            table.id();
            table.string("name").unique();
            table.text("description").nullable();
            table.string("timezone").length(64).default("UTC");
            table.boolean("is_default").default(false);
            table.boolean("is_active").default(true);
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("service_desk_business_hours_time_slots", |table| {
            table.id();
            table
                .foreign_id("schedule_id")
                .references("service_desk_business_hours_schedules")
                .cascade_on_delete();
            // 0 = Sunday ... 6 = Saturday; times are "HH:MM" in the schedule's timezone.
            table.integer("day_of_week");
            table.string("start_time").length(8);
            table.string("end_time").length(8);
            table.timestamps();
            table.index(["schedule_id", "day_of_week"]);
        })
        .await?;

    tx.schema()
        .create("service_desk_holidays", |table| {
            table.id();
            table
                .foreign_id("schedule_id")
                .references("service_desk_business_hours_schedules")
                .cascade_on_delete();
            table.string("name");
            table.date("date");
            table.boolean("is_recurring").default(false);
            table.timestamps();
            table.unique(["schedule_id", "date"]);
        })
        .await?;

    tx.schema()
        .create("service_desk_sla_policies", |table| {
            table.id();
            table.string("name").unique();
            table.text("description").nullable();
            table.big_integer("business_hours_schedule_id").nullable();
            table.json("conditions").nullable();
            table.boolean("is_active").default(true);
            table.integer("sort_order").default(0);
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("service_desk_sla_targets", |table| {
            table.id();
            table
                .foreign_id("sla_policy_id")
                .references("service_desk_sla_policies")
                .cascade_on_delete();
            table.string("priority").length(16);
            table.integer("first_response_time").nullable();
            table.integer("next_response_time").nullable();
            table.integer("resolution_time").nullable();
            table.timestamps();
            table.unique(["sla_policy_id", "priority"]);
        })
        .await?;

    tx.schema()
        .create("service_desk_tickets", |table| {
            table.id();
            table.string("uuid").length(36).unique();
            table.string("reference_number").length(32).unique();
            table
                .foreign_id("department_id")
                .references("service_desk_departments");
            table.big_integer("category_id").nullable();
            table.string("user_type");
            table.string("user_id");
            table.string("assigned_to_type").nullable();
            table.string("assigned_to_id").nullable();
            table.string("title");
            table.long_text("description");
            table.string("status").length(32).default("open");
            table.string("priority").length(16).default("medium");
            table.string("source").length(32).default("web");
            table.string("app_key").length(64).nullable();
            table.big_integer("sla_policy_id").nullable();
            table.timestamp("closed_at").nullable();
            table.timestamp("due_at").nullable();
            table.timestamp("last_replied_at").nullable();
            table.json("metadata").nullable();
            table.timestamps();
            table.index(["user_type", "user_id"]);
            table.index(["assigned_to_type", "assigned_to_id"]);
            table.index(["status", "priority"]);
            table.index(["department_id", "status"]);
            table.index(["app_key"]);
        })
        .await?;

    tx.schema()
        .create("service_desk_ticket_sla", |table| {
            table.id();
            table
                .foreign_id("ticket_id")
                .references("service_desk_tickets")
                .cascade_on_delete();
            table.big_integer("sla_policy_id");
            table.string("priority_at_assignment").length(16);
            table.timestamp("first_response_due_at").nullable();
            table.timestamp("next_response_due_at").nullable();
            table.timestamp("resolution_due_at").nullable();
            table.timestamp("first_responded_at").nullable();
            table.timestamp("resolved_at").nullable();
            table.boolean("first_response_breached").default(false);
            table.boolean("next_response_breached").default(false);
            table.boolean("resolution_breached").default(false);
            table.integer("paused_minutes").default(0);
            table.timestamp("paused_at").nullable();
            table.timestamps();
            table.unique(["ticket_id"]);
        })
        .await?;

    tx.schema()
        .create("service_desk_ticket_comments", |table| {
            table.id();
            table.string("uuid").length(36).unique();
            table
                .foreign_id("ticket_id")
                .references("service_desk_tickets")
                .cascade_on_delete();
            table.string("author_type").nullable();
            table.string("author_id").nullable();
            table.long_text("body");
            table.string("comment_type").length(16).default("reply");
            table.boolean("is_internal").default(false);
            table.json("metadata").nullable();
            table.timestamps();
            table.index(["author_type", "author_id"]);
        })
        .await?;

    tx.schema()
        .create("service_desk_ticket_attachments", |table| {
            table.id();
            table.string("uuid").length(36).unique();
            table
                .foreign_id("ticket_id")
                .references("service_desk_tickets")
                .cascade_on_delete();
            table.big_integer("comment_id").nullable();
            table.string("uploaded_by_type");
            table.string("uploaded_by_id");
            table.string("file_name");
            table.string("file_path").length(512);
            table.string("disk").length(32).default("local");
            table.string("mime_type").length(128).nullable();
            table.big_integer("file_size");
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("service_desk_ticket_history", |table| {
            table.id();
            table
                .foreign_id("ticket_id")
                .references("service_desk_tickets")
                .cascade_on_delete();
            table.string("performer_type").nullable();
            table.string("performer_id").nullable();
            table.string("action").length(64);
            table.string("field").length(64).nullable();
            table.text("old_value").nullable();
            table.text("new_value").nullable();
            table.text("description").nullable();
            table.json("metadata").nullable();
            table.timestamp("logged_at");
            table.index(["ticket_id", "logged_at"]);
        })
        .await?;

    tx.schema()
        .create("service_desk_ticket_watchers", |table| {
            table.id();
            table
                .foreign_id("ticket_id")
                .references("service_desk_tickets")
                .cascade_on_delete();
            table.string("watcher_type");
            table.string("watcher_id");
            table.timestamp("watched_at");
            table.unique(["ticket_id", "watcher_type", "watcher_id"]);
        })
        .await?;

    tx.schema()
        .create("service_desk_tags", |table| {
            table.id();
            table.string("name").unique();
            table.string("slug").unique();
            table.string("color").length(7).nullable();
            table.text("description").nullable();
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("service_desk_taggables", |table| {
            table.id();
            table
                .foreign_id("tag_id")
                .references("service_desk_tags")
                .cascade_on_delete();
            table.string("taggable_type").length(32);
            table.big_integer("taggable_id");
            table.timestamps();
            table.unique(["tag_id", "taggable_type", "taggable_id"]);
            table.index(["taggable_type", "taggable_id"]);
        })
        .await?;

    tx.schema()
        .create("service_desk_service_categories", |table| {
            table.id();
            table.big_integer("parent_id").nullable();
            table.string("name");
            table.string("slug").unique();
            table.text("description").nullable();
            table.string("icon").nullable();
            table.string("visibility").length(16).default("public");
            table.boolean("is_active").default(true);
            table.integer("sort_order").default(0);
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("service_desk_services", |table| {
            table.id();
            table
                .foreign_id("category_id")
                .references("service_desk_service_categories");
            table.big_integer("sla_policy_id").nullable();
            table.big_integer("department_id").nullable();
            table.string("name");
            table.string("slug").unique();
            table.text("description").nullable();
            table.long_text("long_description").nullable();
            table.string("icon").nullable();
            table.boolean("requires_approval").default(false);
            table.string("default_priority").length(16).default("medium");
            table.integer("expected_duration_minutes").nullable();
            table.string("visibility").length(16).default("public");
            table.boolean("is_active").default(true);
            table.integer("sort_order").default(0);
            table.json("metadata").nullable();
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("service_desk_service_form_fields", |table| {
            table.id();
            table
                .foreign_id("service_id")
                .references("service_desk_services")
                .cascade_on_delete();
            table.string("name");
            table.string("label");
            table.string("field_type").length(32);
            table.boolean("is_required").default(false);
            table.json("options").nullable();
            table.text("placeholder").nullable();
            table.text("help_text").nullable();
            table.string("default_value").nullable();
            table.integer("sort_order").default(0);
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("service_desk_service_requests", |table| {
            table.id();
            table.string("uuid").length(36).unique();
            table
                .foreign_id("service_id")
                .references("service_desk_services");
            table.big_integer("ticket_id").nullable();
            table.string("requester_type");
            table.string("requester_id");
            table.json("form_data");
            table.string("status").length(32).default("pending");
            table.text("notes").nullable();
            table.json("metadata").nullable();
            table.timestamps();
            table.index(["requester_type", "requester_id"]);
        })
        .await?;

    tx.schema()
        .create("service_desk_service_request_approvals", |table| {
            table.id();
            table
                .foreign_id("service_request_id")
                .references("service_desk_service_requests")
                .cascade_on_delete();
            table.string("approver_type").nullable();
            table.string("approver_id").nullable();
            table.string("status").length(16).default("pending");
            table.text("comment").nullable();
            table.integer("step_order").default(1);
            table.timestamp("decided_at").nullable();
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("service_desk_kb_categories", |table| {
            table.id();
            table.big_integer("parent_id").nullable();
            table.string("name");
            table.string("slug").unique();
            table.text("description").nullable();
            table.string("icon").nullable();
            table.string("visibility").length(16).default("public");
            table.boolean("is_active").default(true);
            table.integer("sort_order").default(0);
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("service_desk_kb_articles", |table| {
            table.id();
            table.string("uuid").length(36).unique();
            table
                .foreign_id("category_id")
                .references("service_desk_kb_categories");
            table.string("title");
            table.string("slug").unique();
            table.long_text("content");
            table.text("excerpt").nullable();
            table.string("author_type");
            table.string("author_id");
            table.string("status").length(16).default("draft");
            table.string("visibility").length(16).default("public");
            table.string("seo_title").nullable();
            table.text("seo_description").nullable();
            table.big_integer("view_count").default(0);
            table.integer("helpful_count").default(0);
            table.integer("not_helpful_count").default(0);
            table.timestamp("published_at").nullable();
            table.integer("current_version").default(1);
            table.json("metadata").nullable();
            table.timestamps();
        })
        .await?;

    tx.schema()
        .create("service_desk_kb_article_versions", |table| {
            table.id();
            table
                .foreign_id("article_id")
                .references("service_desk_kb_articles")
                .cascade_on_delete();
            table.integer("version_number");
            table.string("title");
            table.long_text("content");
            table.text("excerpt").nullable();
            table.string("editor_type");
            table.string("editor_id");
            table.text("change_notes").nullable();
            table.timestamp("versioned_at");
            table.unique(["article_id", "version_number"]);
        })
        .await?;

    tx.schema()
        .create("service_desk_kb_article_feedback", |table| {
            table.id();
            table
                .foreign_id("article_id")
                .references("service_desk_kb_articles")
                .cascade_on_delete();
            table.string("user_type").nullable();
            table.string("user_id").nullable();
            table.boolean("is_helpful");
            table.text("comment").nullable();
            table.string("ip_address").length(45).nullable();
            table.timestamp("given_at");
        })
        .await?;

    tx.schema()
        .create("service_desk_kb_article_ticket", |table| {
            table.id();
            table
                .foreign_id("article_id")
                .references("service_desk_kb_articles")
                .cascade_on_delete();
            table
                .foreign_id("ticket_id")
                .references("service_desk_tickets")
                .cascade_on_delete();
            table.timestamp("linked_at");
            table.unique(["article_id", "ticket_id"]);
        })
        .await?;

    Ok(())
}
