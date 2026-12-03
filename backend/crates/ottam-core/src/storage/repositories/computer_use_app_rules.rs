use crate::storage::error::StorageError;
use crate::storage::schema::computer_use_app_rules;
use diesel::prelude::*;
use diesel::sqlite::SqliteConnection;

/// A lasting answer for one app: `allow` or `deny`.
#[derive(Debug, Clone, PartialEq, Eq, Queryable, Selectable, Insertable)]
#[diesel(table_name = computer_use_app_rules)]
pub struct ComputerUseAppRuleRecord {
    pub bundle_id: String,
    pub rule: String,
    pub decided_at: i64,
}

/// The apps the user answered for once and for all.
pub struct ComputerUseAppRuleRepository;

impl ComputerUseAppRuleRepository {
    pub fn list(
        connection: &mut SqliteConnection,
    ) -> Result<Vec<ComputerUseAppRuleRecord>, StorageError> {
        Ok(computer_use_app_rules::table
            .order(computer_use_app_rules::bundle_id)
            .select(ComputerUseAppRuleRecord::as_select())
            .load(connection)?)
    }

    pub fn set(
        connection: &mut SqliteConnection,
        record: &ComputerUseAppRuleRecord,
    ) -> Result<(), StorageError> {
        diesel::insert_into(computer_use_app_rules::table)
            .values(record)
            .on_conflict(computer_use_app_rules::bundle_id)
            .do_update()
            .set((
                computer_use_app_rules::rule.eq(&record.rule),
                computer_use_app_rules::decided_at.eq(record.decided_at),
            ))
            .execute(connection)?;
        Ok(())
    }

    pub fn remove(connection: &mut SqliteConnection, bundle_id: &str) -> Result<(), StorageError> {
        diesel::delete(computer_use_app_rules::table.find(bundle_id)).execute(connection)?;
        Ok(())
    }
}
