use crate::storage::error::StorageError;
use crate::storage::schema::computer_use_app_rules;
use diesel::prelude::*;
use diesel::sqlite::SqliteConnection;

diesel::define_sql_function! {
    /// SQLite's `lower`, which folds ASCII only, as bundle ids are.
    fn lower(text: diesel::sql_types::Text) -> diesel::sql_types::Text;
}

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
    /// Oldest decision first, so where two spellings of one bundle id were
    /// both kept, the later one wins as the list is read in order.
    pub fn list(
        connection: &mut SqliteConnection,
    ) -> Result<Vec<ComputerUseAppRuleRecord>, StorageError> {
        Ok(computer_use_app_rules::table
            .order((computer_use_app_rules::decided_at, computer_use_app_rules::bundle_id))
            .select(ComputerUseAppRuleRecord::as_select())
            .load(connection)?)
    }

    /// Store `record`, replacing a rule stored under any other spelling of
    /// its bundle id: macOS matches bundle ids in any case.
    pub fn set(
        connection: &mut SqliteConnection,
        record: &ComputerUseAppRuleRecord,
    ) -> Result<(), StorageError> {
        connection.transaction::<_, StorageError, _>(|connection| {
            Self::remove(connection, &record.bundle_id)?;
            diesel::insert_into(computer_use_app_rules::table)
                .values(record)
                .execute(connection)?;
            Ok(())
        })
    }

    /// Forget the rule for `bundle_id` under every spelling.
    pub fn remove(connection: &mut SqliteConnection, bundle_id: &str) -> Result<(), StorageError> {
        diesel::delete(
            computer_use_app_rules::table
                .filter(lower(computer_use_app_rules::bundle_id).eq(bundle_id.to_ascii_lowercase())),
        )
        .execute(connection)?;
        Ok(())
    }
}
