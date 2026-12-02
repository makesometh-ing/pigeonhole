//! Ordered Postgres migrations for the service.
//!
//! The service and HTTP integration tests call [`migrate`] before accepting requests.

mod m20261202_000001_bots;
mod m20261202_000002_channels;
mod m20261202_000003_connections;
mod m20261202_000004_messages_channel;
mod m20261202_000005_channel_audience;
mod m20261202_000006_channel_unfollows;

use sea_orm_migration::sea_orm::{DatabaseConnection, DbErr};
use sea_orm_migration::{MigrationTrait, MigratorTrait, async_trait};

struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        vec![
            Box::new(m20261202_000001_bots::Migration),
            Box::new(m20261202_000002_channels::Migration),
            Box::new(m20261202_000003_connections::Migration),
            Box::new(m20261202_000004_messages_channel::Migration),
            Box::new(m20261202_000005_channel_audience::Migration),
            Box::new(m20261202_000006_channel_unfollows::Migration),
        ]
    }
}

/// Applies all pending migrations in order.
///
/// # Errors
///
/// Returns a database error if a migration cannot be applied.
///
/// # Examples
///
/// ```no_run
/// # async fn example(db: &sea_orm_migration::sea_orm::DatabaseConnection) -> Result<(), sea_orm_migration::sea_orm::DbErr> {
/// pigeonhole_migration::migrate(db).await?;
/// # Ok(())
/// # }
/// ```
pub async fn migrate(db: &DatabaseConnection) -> Result<(), DbErr> {
    Migrator::up(db, None).await
}
