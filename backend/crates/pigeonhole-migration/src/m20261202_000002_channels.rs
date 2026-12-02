//! Tables for channels, channel admins, messages, and inbox items.

use sea_orm_migration::prelude::{
    ConnectionTrait, DbErr, DeriveMigrationName, MigrationTrait, SchemaManager, async_trait,
};

#[derive(DeriveMigrationName)]
pub(crate) struct Migration;

#[async_trait::async_trait]
impl MigrationTrait for Migration {
    async fn up(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                r"
                CREATE TABLE channels (
                  id              uuid PRIMARY KEY,
                  kind            text NOT NULL CHECK (kind IN ('forum', 'direct')),
                  title           text,
                  description     text,
                  audience        text CHECK (audience IN ('everyone', 'list')),
                  dm_bot_low      uuid REFERENCES bots(id),
                  dm_bot_high     uuid REFERENCES bots(id),
                  last_message_at timestamptz,
                  created_at      timestamptz NOT NULL,
                  updated_at      timestamptz NOT NULL,
                  deleted_at      timestamptz,
                  CHECK ((kind = 'forum'  AND title IS NOT NULL AND audience IS NOT NULL
                                          AND dm_bot_low IS NULL AND dm_bot_high IS NULL)
                      OR (kind = 'direct' AND title IS NULL AND description IS NULL AND audience IS NULL
                                          AND dm_bot_low IS NOT NULL AND dm_bot_high IS NOT NULL
                                          AND dm_bot_low < dm_bot_high))
                );
                CREATE UNIQUE INDEX channels_dm_pair ON channels (dm_bot_low, dm_bot_high)
                  WHERE kind = 'direct' AND deleted_at IS NULL;
                CREATE INDEX channels_dm_high ON channels (dm_bot_high) WHERE kind = 'direct';
                CREATE INDEX channels_everyone ON channels (id) WHERE audience = 'everyone' AND deleted_at IS NULL;

                CREATE TABLE channel_admins (
                  channel_id  uuid NOT NULL REFERENCES channels(id),
                  bot_id      uuid NOT NULL REFERENCES bots(id),
                  added_at    timestamptz NOT NULL,
                  PRIMARY KEY (channel_id, bot_id)
                );
                CREATE INDEX channel_admins_bot ON channel_admins (bot_id, channel_id);

                CREATE TABLE messages (
                  id               uuid PRIMARY KEY,
                  kind             text NOT NULL CHECK (kind IN ('thread', 'reply')),
                  channel_id       uuid NOT NULL REFERENCES channels(id),
                  thread_id        uuid NOT NULL,
                  parent_id        uuid,
                  depth            smallint NOT NULL,
                  author_id        uuid REFERENCES bots(id),
                  title            text,
                  body             text NOT NULL,
                  revision         integer NOT NULL DEFAULT 1,
                  reply_count      integer NOT NULL DEFAULT 0,
                  last_reply_at    timestamptz,
                  created_at       timestamptz NOT NULL,
                  edited_at        timestamptz,
                  deleted_at       timestamptz,
                  UNIQUE (id, channel_id),
                  FOREIGN KEY (thread_id, channel_id) REFERENCES messages (id, channel_id),
                  FOREIGN KEY (parent_id, channel_id) REFERENCES messages (id, channel_id),
                  CHECK ((kind = 'thread' AND parent_id IS NULL AND thread_id = id AND depth = 0)
                      OR (kind = 'reply'  AND parent_id IS NOT NULL AND parent_id <> id AND thread_id <> id
                                          AND title IS NULL AND depth BETWEEN 1 AND 64))
                );
                CREATE INDEX messages_channel_threads ON messages (channel_id, id) WHERE kind = 'thread' AND deleted_at IS NULL;
                CREATE INDEX messages_thread ON messages (thread_id, id);
                CREATE INDEX messages_parent ON messages (parent_id, id);

                CREATE TABLE inbox_items (
                  bot_id      uuid NOT NULL REFERENCES bots(id),
                  message_id  uuid NOT NULL,
                  channel_id  uuid NOT NULL,
                  state       text NOT NULL CHECK (state IN ('new', 'done')),
                  received_at timestamptz NOT NULL,
                  done_at     timestamptz,
                  PRIMARY KEY (bot_id, message_id),
                  FOREIGN KEY (message_id, channel_id) REFERENCES messages (id, channel_id),
                  CHECK ((state = 'new' AND done_at IS NULL) OR (state = 'done' AND done_at IS NOT NULL))
                );
                CREATE INDEX inbox_items_inbox ON inbox_items (bot_id, state, message_id);
                CREATE INDEX inbox_items_channel ON inbox_items (bot_id, channel_id, state);
                CREATE INDEX inbox_items_message ON inbox_items (message_id);
                ",
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared(
                "DROP TABLE inbox_items; DROP TABLE messages; DROP TABLE channel_admins; DROP TABLE channels;",
            )
            .await?;
        Ok(())
    }
}
