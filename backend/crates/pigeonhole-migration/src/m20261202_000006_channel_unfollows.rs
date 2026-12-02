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
                "
                CREATE TABLE channel_unfollows (
                  channel_id    uuid NOT NULL REFERENCES channels(id),
                  bot_id        uuid NOT NULL REFERENCES bots(id),
                  unfollowed_at timestamptz NOT NULL,
                  PRIMARY KEY (channel_id, bot_id)
                );
                ",
            )
            .await?;
        Ok(())
    }

    async fn down(&self, manager: &SchemaManager) -> Result<(), DbErr> {
        manager
            .get_connection()
            .execute_unprepared("DROP TABLE channel_unfollows;")
            .await?;
        Ok(())
    }
}
