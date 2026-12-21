//! The WCA's numeric live results error codes, as in its
//! `lib/live/error_codes.rb`. Errors answer `{"error": <code>}`.

// Round lifecycle errors
pub const PREVIOUS_ROUND_NOT_FINISHED: i64 = -1000;
pub const ROUND_ALREADY_OPEN: i64 = -1001;
pub const NO_COMPETITORS_ADVANCING: i64 = -1002;
pub const REGULATION_9M1_VIOLATED: i64 = -1003;
pub const REGULATION_9M2_VIOLATED: i64 = -1004;
pub const REGULATION_9M3_VIOLATED: i64 = -1005;
pub const ROUND_LOCKED: i64 = -1006;
pub const ROUND_HAS_RESULTS: i64 = -1007;

// Competitor errors
pub const ROUND_NOT_OPEN: i64 = -2000;
pub const COMPETITOR_HAS_RESULTS: i64 = -2001;
pub const CANNOT_ADVANCE_IN_FIRST_ROUND: i64 = -2002;
pub const ADVANCING_COMPETITORS_MISMATCH: i64 = -2003;
pub const QUITTING_EMPTIES_ROUND: i64 = -2004;

// Result entry errors
pub const COMPETITOR_NOT_IN_ROUND: i64 = -3000;
pub const ZERO_ATTEMPT_VALUE: i64 = -3001;

/// The code for the clause of regulation 9m that opening a round would break.
pub fn regulation_9m_violation(clause: &str) -> i64 {
    match clause {
        "9m1" => REGULATION_9M1_VIOLATED,
        "9m2" => REGULATION_9M2_VIOLATED,
        _ => REGULATION_9M3_VIOLATED,
    }
}
