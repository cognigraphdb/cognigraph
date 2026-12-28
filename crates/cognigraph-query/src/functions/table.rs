//! Every built-in function: its name, how many arguments it takes and what it
//! does with them.

use super::aggregate::{
    fn_avg, fn_max, fn_median, fn_min, fn_percentile, fn_stddev, fn_stddev_sample, fn_sum,
    fn_variance, fn_variance_sample,
};
use super::date::{date_part, fn_date_add, fn_date_diff, fn_date_timestamp, fn_date_trunc, fn_now};
use super::list::{fn_position, fn_range, fn_reverse};
use super::numeric::{
    fn_abs, fn_ceil, fn_cosine_similarity, fn_exp, fn_floor, fn_log, fn_log10, fn_pow, fn_round,
    fn_sqrt,
};
use super::object::{fn_attributes, fn_keep, fn_merge, fn_unset, fn_values, fn_zip};
use super::regex::{fn_regex_replace, fn_regex_test};
use super::string::{
    fn_byte_length, fn_byte_span, fn_concat, fn_concat_separator, fn_contains, fn_lower,
    fn_normalize_nfc, fn_split, fn_starts_with, fn_substring, fn_trim, fn_upper,
};
use super::value::{
    fn_coalesce, fn_first, fn_flatten, fn_has, fn_intersection, fn_is_same_collection, fn_last,
    fn_length, fn_minus, fn_parse_identifier, fn_slice, fn_sorted, fn_sorted_unique, fn_to_bool,
    fn_to_number, fn_to_string, fn_typename, fn_unique,
};
use super::{Eval, FunctionDef};
use Eval::{Bounded, Reads, Takes};

const fn def(
    name: &'static str,
    min_args: usize,
    max_args: Option<usize>,
    eval: Eval,
) -> FunctionDef {
    FunctionDef {
        name,
        min_args,
        max_args,
        eval,
    }
}

pub const FUNCTIONS: &[FunctionDef] = &[
    def("NORMALIZE_NFC", 1, Some(1), Reads(fn_normalize_nfc)),
    def("COALESCE", 1, None, Reads(fn_coalesce)),
    // AQL spells the same operation NOT_NULL; both are accepted so the reflex
    // works whichever the author learned.
    def("NOT_NULL", 1, None, Reads(fn_coalesce)),
    def(
        "IS_SAME_COLLECTION",
        2,
        Some(2),
        Reads(fn_is_same_collection),
    ),
    def("PARSE_IDENTIFIER", 1, Some(1), Reads(fn_parse_identifier)),
    def("LENGTH", 1, Some(1), Reads(fn_length)),
    def("UPPER", 1, Some(1), Reads(fn_upper)),
    def("LOWER", 1, Some(1), Reads(fn_lower)),
    def("TRIM", 1, Some(1), Reads(fn_trim)),
    def("CONTAINS", 2, Some(2), Reads(fn_contains)),
    def("STARTS_WITH", 2, Some(2), Reads(fn_starts_with)),
    def("SUBSTRING", 2, Some(3), Reads(fn_substring)),
    // AQL has a SUBSTRING_BYTES that takes a length. Another name, so that a
    // query brought from there does not run with an end in its place.
    def("BYTE_SPAN", 3, Some(5), Reads(fn_byte_span)),
    def("BYTE_LENGTH", 1, Some(1), Reads(fn_byte_length)),
    def("CONCAT", 1, None, Reads(fn_concat)),
    def("CONCAT_SEPARATOR", 2, None, Bounded(fn_concat_separator)),
    def("SPLIT", 2, Some(2), Bounded(fn_split)),
    def("ABS", 1, Some(1), Reads(fn_abs)),
    def("FLOOR", 1, Some(1), Reads(fn_floor)),
    def("CEIL", 1, Some(1), Reads(fn_ceil)),
    def("ROUND", 1, Some(1), Reads(fn_round)),
    def("SQRT", 1, Some(1), Reads(fn_sqrt)),
    def("POW", 2, Some(2), Reads(fn_pow)),
    def("EXP", 1, Some(1), Reads(fn_exp)),
    def("LOG", 1, Some(1), Reads(fn_log)),
    def("LOG10", 1, Some(1), Reads(fn_log10)),
    def("MIN", 1, Some(1), Reads(fn_min)),
    def("MAX", 1, Some(1), Reads(fn_max)),
    def("SUM", 1, Some(1), Reads(fn_sum)),
    def("AVG", 1, Some(1), Reads(fn_avg)),
    def("MEDIAN", 1, Some(1), Reads(fn_median)),
    def("PERCENTILE", 2, Some(3), Reads(fn_percentile)),
    def("VARIANCE", 1, Some(1), Reads(fn_variance)),
    def("VARIANCE_SAMPLE", 1, Some(1), Reads(fn_variance_sample)),
    def("STDDEV", 1, Some(1), Reads(fn_stddev)),
    def("STDDEV_SAMPLE", 1, Some(1), Reads(fn_stddev_sample)),
    def("FIRST", 1, Some(1), Reads(fn_first)),
    def("LAST", 1, Some(1), Reads(fn_last)),
    // Registered so name and arity validate like any other function; the
    // evaluator intercepts it, because it reads documents rather than values
    // and `fn(&[Value]) -> Value` cannot express that.
    def("DOCUMENT", 1, Some(1), Reads(|_| serde_json::Value::Null)),
    def("SLICE", 2, Some(3), Reads(fn_slice)),
    def("FLATTEN", 1, Some(2), Reads(fn_flatten)),
    def("RANGE", 2, Some(3), Bounded(fn_range)),
    def("REVERSE", 1, Some(1), Takes(fn_reverse)),
    def("POSITION", 2, Some(3), Reads(fn_position)),
    def("INTERSECTION", 2, None, Reads(fn_intersection)),
    def("MINUS", 2, None, Reads(fn_minus)),
    def("TO_NUMBER", 1, Some(1), Reads(fn_to_number)),
    def("TO_STRING", 1, Some(1), Reads(fn_to_string)),
    def("TO_BOOL", 1, Some(1), Reads(fn_to_bool)),
    def("REGEX_TEST", 2, Some(3), Reads(fn_regex_test)),
    def("REGEX_REPLACE", 3, Some(4), Bounded(fn_regex_replace)),
    def("DATE_ADD", 3, Some(3), Reads(fn_date_add)),
    def("UNIQUE", 1, Some(1), Reads(fn_unique)),
    def("SORTED", 1, Some(1), Reads(fn_sorted)),
    def("SORTED_UNIQUE", 1, Some(1), Reads(fn_sorted_unique)),
    def("HAS", 2, Some(2), Reads(fn_has)),
    def("MERGE", 1, None, Takes(fn_merge)),
    def("UNSET", 2, None, Takes(fn_unset)),
    def("KEEP", 2, None, Takes(fn_keep)),
    def("ATTRIBUTES", 1, Some(3), Takes(fn_attributes)),
    def("VALUES", 1, Some(2), Takes(fn_values)),
    def("ZIP", 2, Some(2), Takes(fn_zip)),
    def("TYPENAME", 1, Some(1), Reads(fn_typename)),
    def("NOW", 0, Some(0), Reads(fn_now)),
    def(
        "DATE_YEAR",
        1,
        Some(1),
        Reads(|args| date_part(args, |d| i64::from(d.year()))),
    ),
    def(
        "DATE_MONTH",
        1,
        Some(1),
        Reads(|args| date_part(args, |d| i64::from(u8::from(d.month())))),
    ),
    def(
        "DATE_DAY",
        1,
        Some(1),
        Reads(|args| date_part(args, |d| i64::from(d.day()))),
    ),
    def(
        "DATE_HOUR",
        1,
        Some(1),
        Reads(|args| date_part(args, |d| i64::from(d.hour()))),
    ),
    def(
        "DATE_MINUTE",
        1,
        Some(1),
        Reads(|args| date_part(args, |d| i64::from(d.minute()))),
    ),
    def(
        "DATE_SECOND",
        1,
        Some(1),
        Reads(|args| date_part(args, |d| i64::from(d.second()))),
    ),
    def(
        "DATE_DAYOFWEEK",
        1,
        Some(1),
        Reads(|args| date_part(args, |d| d.weekday().number_days_from_sunday().into())),
    ),
    def("DATE_TRUNC", 2, Some(2), Reads(fn_date_trunc)),
    def("DATE_TIMESTAMP", 1, Some(1), Reads(fn_date_timestamp)),
    def("COSINE_SIMILARITY", 2, Some(2), Reads(fn_cosine_similarity)),
    def("DATE_DIFF", 3, Some(3), Reads(fn_date_diff)),
];
