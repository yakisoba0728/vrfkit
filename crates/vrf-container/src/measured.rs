//! Exact release keys for the optional, measured container projections.
//! An otherwise parseable header may come from an unmeasured branch.

#[rustfmt::skip]
pub(super) fn release(branch: &str) -> Option<&str> {
    let v = branch.strip_prefix("++Ares-Core+release-")?;
    matches!(v,
        "11.06" | "11.07" | "11.08" | "11.09" | "11.10" | "11.11" |
        "12.00" | "12.01" | "12.02" | "12.03" | "12.04" | "12.05" |
        "12.06" | "12.07" | "12.08" | "12.09" | "12.10" | "12.11" |
        "13.00" | "13.01" | "13.02" | "13.04" | "13.05" | "13.06" |
        "13.08" | "13.09" | "13.10" | "13.11" | "china-13.11"
    ).then_some(v)
}
