//! Each table feature enables one writer. All record types are unconditional.

#[cfg(any(
    feature = "actors",
    feature = "checkpoint-context",
    feature = "events",
    feature = "fields",
    feature = "movement",
    feature = "net-guids",
    feature = "partials"
))]
macro_rules! table {
    (@types $table:ident, $writer:ident, $row:ident $(, #[$doc:meta])*) => {
        #[doc = concat!("Table marker for [`", stringify!($row), "`](crate::", stringify!($row), ").")]
        pub struct $table;

        #[doc = concat!("Streaming Parquet writer for [`", stringify!($table), "`].")]
        $(#[$doc])*
        pub type $writer<W> = crate::TableWriter<$table, W>;
    };
    (
        $(#[$doc:meta])*
        $table:ident, $writer:ident, $row:ident, $schema:ident,
        group: $group:expr,
        dictionary: [$($column:literal),+ $(,)?]
        $(, budget_mib: $budget:literal, bytes: |$record:ident| $bytes:expr)?
        $(, initial_capacity: $capacity:literal)? $(,)?
    ) => {
        table!(@types $table, $writer, $row $(, #[$doc])*);
        impl crate::Table for $table {
            type Row = crate::$row;
            const DEFAULT_ROW_GROUP_SIZE: usize = $group;
            const DICTIONARY_COLUMNS: &'static [&'static str] = &[$($column),+];
            $(
                const MAX_BUFFERED_BYTES: usize = $budget * 1024 * 1024;
                fn retained_bytes($record: &Self::Row) -> usize {
                    $bytes
                }
            )?
            $(fn initial_capacity(_: usize) -> usize {
                $capacity
            })?
            fn schema() -> std::sync::Arc<arrow_schema::Schema> {
                crate::schema::$schema()
            }
            fn build_batch(rows: &[Self::Row]) -> Result<arrow_array::RecordBatch, crate::ExportError> {
                super::batch(Self::schema(), crate::$row::columns(rows.iter())?)
            }
        }
    };
}

#[cfg(feature = "actors")]
pub mod actors;
#[cfg(feature = "checkpoint-context")]
pub mod checkpoints;
#[cfg(feature = "events")]
pub mod events;
#[cfg(feature = "fields")]
pub mod fields;
#[cfg(feature = "movement")]
pub mod movement;
#[cfg(feature = "net-guids")]
pub mod net_guids;
#[cfg(feature = "partials")]
pub mod partials;

#[cfg(any(
    feature = "actors",
    feature = "checkpoint-context",
    feature = "events",
    feature = "fields",
    feature = "movement",
    feature = "net-guids",
    feature = "partials"
))]
fn batch(
    schema: std::sync::Arc<arrow_schema::Schema>,
    columns: Vec<arrow_array::ArrayRef>,
) -> Result<arrow_array::RecordBatch, crate::ExportError> {
    arrow_array::RecordBatch::try_new(schema, columns)
        .map_err(|e| crate::ExportError::Parquet(e.into()))
}
