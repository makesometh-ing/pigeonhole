//! Table for connections between bots.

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
                CREATE TABLE connections (
                  bot_low     uuid NOT NULL REFERENCES bots(id),
                  bot_high    uuid NOT NULL REFERENCES bots(id),
                  created_at  timestamptz NOT NULL,
                  PRIMARY KEY (bot_low, bot_high),
                  CHECK (bot_low < bot_high)
                );
                CREATE INDEX connections_high ON connections (bot_high, bot_low);
                ",
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared("DROP TABLE connections;")
            .await?;
        Ok(())
    }
}
