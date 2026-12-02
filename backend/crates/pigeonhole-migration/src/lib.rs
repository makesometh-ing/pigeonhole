//! Ordered Postgres migrations for the service.
//!
//! The service and HTTP integration tests call [`migrate`] before accepting requests.

use sea_orm_migration::sea_orm::{DatabaseConnection, DbErr};
use sea_orm_migration::{MigrationTrait, MigratorTrait, async_trait};

struct Migrator;

#[async_trait::async_trait]
impl MigratorTrait for Migrator {
    fn migrations() -> Vec<Box<dyn MigrationTrait>> {
        Vec::new()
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
