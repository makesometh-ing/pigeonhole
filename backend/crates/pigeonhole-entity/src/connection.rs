//! Rows and relations for connections between bots.
//!
//! Each row has the two bot ids in UUID order. The ids form the primary key.

use sea_orm::entity::prelude::{
    ActiveModelBehavior, DateTimeUtc, DeriveEntityModel, DerivePrimaryKey, DeriveRelation,
    EntityTrait, EnumIter, PrimaryKeyTrait, Uuid,
};

/// A connection between two bots.
#[derive(Clone, Debug, PartialEq, Eq, DeriveEntityModel)]
#[sea_orm(table_name = "connections")]
pub struct Model {
    #[sea_orm(primary_key, auto_increment = false)]
    pub bot_low: Uuid,
    #[sea_orm(primary_key, auto_increment = false)]
    pub bot_high: Uuid,
    pub created_at: DateTimeUtc,
}

/// The two bot relations of a connection.
#[derive(Clone, Copy, Debug, EnumIter, DeriveRelation)]
pub enum Relation {
    #[sea_orm(
        belongs_to = "super::bot::Entity",
        from = "Column::BotLow",
        to = "super::bot::Column::Id"
    )]
    BotLow,
    #[sea_orm(
        belongs_to = "super::bot::Entity",
        from = "Column::BotHigh",
        to = "super::bot::Column::Id"
    )]
    BotHigh,
}

impl ActiveModelBehavior for ActiveModel {}
