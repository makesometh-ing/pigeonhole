//! Tables for registered bots and API key hashes.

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
                "CREATE TABLE bots (
                    id uuid PRIMARY KEY,
                    display_name text NOT NULL,
                    description text,
                    disabled_at timestamptz,
                    created_at timestamptz NOT NULL,
                    updated_at timestamptz NOT NULL
                );
                CREATE TABLE api_keys (
                    id uuid PRIMARY KEY,
                    bot_id uuid NOT NULL REFERENCES bots(id),
                    key_hash bytea NOT NULL UNIQUE,
                    created_at timestamptz NOT NULL,
                    revoked_at timestamptz
                );
                CREATE UNIQUE INDEX api_keys_one_active
                    ON api_keys (bot_id) WHERE revoked_at IS NULL;",
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared("DROP TABLE api_keys; DROP TABLE bots;")
            .await?;
        Ok(())
    }
}
