//! Starts write transactions with a Postgres statement timeout.

use sea_orm::{ConnectionTrait, DatabaseConnection, DatabaseTransaction, DbErr, TransactionTrait};

pub(crate) async fn begin_write(db: &DatabaseConnection) -> Result<DatabaseTransaction, DbErr> {
    let transaction = db.begin().await?;
    // See spec section 14.3.
    transaction
        .execute_unprepared("SET LOCAL statement_timeout = '15s'")
        .await?;
    Ok(transaction)
}
