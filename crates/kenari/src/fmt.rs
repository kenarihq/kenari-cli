//! Small formatting helpers shared by the commands.

use kenari_core::catalog::CatalogSource;

use crate::i18n::t;

/// Pretty JSON for `--json` output. The values we print are plain data, so encoding
/// cannot fail.
///
/// Redacted (R36): whatever a document holds, a key-shaped string in it prints as
/// `kn-****`.
pub fn json(value: &impl serde::Serialize) -> String {
    kenari_core::redact::redact(
        &serde_json::to_string_pretty(value).expect("plain data always serializes"),
    )
}

/// `45s`, `5m`, `3h`, `2d`: the largest whole unit, floored.
pub fn age(secs: u64) -> String {
    if secs < 60 {
        format!("{secs}s")
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else if secs < 86_400 {
        format!("{}h", secs / 3600)
    } else {
        format!("{}d", secs / 86_400)
    }
}

/// `1234567` becomes `1.234.567`, the grouping Indonesian readers expect.
pub fn group(n: i64) -> String {
    group_with(n, '.')
}

/// [`group`] with the separator of the reader's language.
fn group_with(n: i64, separator: char) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    for (i, c) in digits.chars().enumerate() {
        // `is_multiple_of` would read better, but it needs a newer Rust than the 1.88 MSRV.
        let to_group_end = (digits.len() - i) % 3;
        if i > 0 && to_group_end == 0 {
            out.push(separator);
        }
        out.push(c);
    }
    if n < 0 {
        out.insert(0, '-');
    }
    out
}

/// Whole rupiah: `Rp12.500`.
pub fn rp(amount: i64) -> String {
    if amount < 0 {
        format!("-Rp{}", group(-amount))
    } else {
        format!("Rp{}", group(amount))
    }
}

/// Whole rupiah grouped for the reader's language: `Rp49.000` in Indonesian,
/// `Rp49,000` in English.
pub fn rp_locale(amount: i64) -> String {
    let separator = match crate::i18n::lang() {
        crate::i18n::Lang::Id => '.',
        crate::i18n::Lang::En => ',',
    };
    let grouped = group_with(amount, separator);
    if let Some(rest) = grouped.strip_prefix('-') {
        format!("-Rp{rest}")
    } else {
        format!("Rp{grouped}")
    }
}

/// Whole rupiah for a sentence: `Rp 12.400` in Indonesian, `Rp 12,400` in English, each
/// with the grouping its readers use.
pub fn rp_spaced(amount: i64) -> String {
    let separator = match crate::i18n::lang() {
        crate::i18n::Lang::Id => '.',
        crate::i18n::Lang::En => ',',
    };
    format!("Rp {}", group_with(amount, separator))
}

/// A price in micro-rupiah per 1M tokens as rupiah, with up to two decimals when the
/// price is not a whole rupiah (`Rp0,40`), so a cheap model never reads as free.
pub fn rp_from_micro(micro: i64) -> String {
    // Hundredths of a rupiah, rounded to nearest.
    let cents = (micro.saturating_add(5_000)).div_euclid(10_000);
    let (whole, frac) = (cents.div_euclid(100), cents.rem_euclid(100));
    if frac == 0 {
        rp(whole)
    } else {
        format!(
            "{},{}",
            rp(whole),
            format!("{frac:02}").trim_end_matches('0')
        )
    }
}

/// `256000` becomes `256k`, `1000000` becomes `1M`; anything not round stays exact.
pub fn compact_count(n: u64) -> String {
    let (rest_of_million, rest_of_thousand) = (n % 1_000_000, n % 1_000);
    if n >= 1_000_000 && rest_of_million == 0 {
        format!("{}M", n / 1_000_000)
    } else if n >= 1_000 && rest_of_thousand == 0 {
        format!("{}k", n / 1_000)
    } else {
        n.to_string()
    }
}

/// `2026-10-07` from epoch seconds.
pub fn date(epoch: i64) -> String {
    time::OffsetDateTime::from_unix_timestamp(epoch)
        .ok()
        .and_then(|t| {
            t.format(time::macros::format_description!("[year]-[month]-[day]"))
                .ok()
        })
        .unwrap_or_else(|| "?".to_string())
}

/// One line for where a catalog came from.
pub fn catalog_source(source: &CatalogSource, gateway: &str) -> String {
    match source {
        CatalogSource::Live => t!("catalog_source.live", gateway = gateway),
        CatalogSource::Cache { age_secs } => {
            t!("catalog_source.cache", age = age(*age_secs))
        }
        CatalogSource::StaleCache { age_secs, error } => {
            t!("catalog_source.stale", age = age(*age_secs), error = error)
        }
        CatalogSource::Embedded { built_at } => {
            t!("catalog_source.embedded", built_at = built_at)
        }
    }
}

/// Left-aligned columns separated by two spaces, numbers right-aligned where
/// `right[i]` is set. The first row is the header. No trailing whitespace.
pub fn table(rows: &[Vec<String>], right: &[bool]) -> String {
    let cols = rows.iter().map(Vec::len).max().unwrap_or(0);
    let mut widths = vec![0usize; cols];
    for row in rows {
        for (i, cell) in row.iter().enumerate() {
            widths[i] = widths[i].max(cell.chars().count());
        }
    }
    let mut out = String::new();
    for row in rows {
        let mut line = String::new();
        for (i, cell) in row.iter().enumerate() {
            if i > 0 {
                line.push_str("  ");
            }
            let pad = widths[i] - cell.chars().count();
            if right.get(i).copied().unwrap_or(false) {
                line.push_str(&" ".repeat(pad));
                line.push_str(cell);
            } else {
                line.push_str(cell);
                line.push_str(&" ".repeat(pad));
            }
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ages_use_the_largest_whole_unit() {
        assert_eq!(age(0), "0s");
        assert_eq!(age(59), "59s");
        assert_eq!(age(60), "1m");
        assert_eq!(age(3599), "59m");
        assert_eq!(age(3600), "1h");
        assert_eq!(age(86_400 * 3 + 5), "3d");
    }

    #[test]
    fn rupiah_groups_thousands_and_keeps_sub_rupiah_prices_visible() {
        assert_eq!(rp(0), "Rp0");
        assert_eq!(rp(12_500), "Rp12.500");
        assert_eq!(rp(-1_234_567), "-Rp1.234.567");
        assert_eq!(rp_from_micro(0), "Rp0");
        assert_eq!(rp_from_micro(12_500_000_000), "Rp12.500");
        assert_eq!(rp_from_micro(400_000), "Rp0,4");
        assert_eq!(rp_from_micro(1_250_000), "Rp1,25");
    }

    #[test]
    fn rupiah_in_a_sentence_groups_as_its_reader_does() {
        use crate::i18n::{with_lang, Lang};
        assert_eq!(with_lang(Lang::Id, || rp_spaced(12_400)), "Rp 12.400");
        assert_eq!(with_lang(Lang::En, || rp_spaced(12_400)), "Rp 12,400");
        assert_eq!(with_lang(Lang::En, || rp_spaced(1_234_567)), "Rp 1,234,567");
        assert_eq!(with_lang(Lang::Id, || rp_spaced(999)), "Rp 999");
        assert_eq!(with_lang(Lang::En, || rp_spaced(0)), "Rp 0");
    }

    #[test]
    fn rupiah_locale_groups_without_space() {
        use crate::i18n::{with_lang, Lang};
        assert_eq!(with_lang(Lang::Id, || rp_locale(49_000)), "Rp49.000");
        assert_eq!(with_lang(Lang::En, || rp_locale(49_000)), "Rp49,000");
        assert_eq!(with_lang(Lang::Id, || rp_locale(-1_500)), "-Rp1.500");
        assert_eq!(with_lang(Lang::En, || rp_locale(-1_500)), "-Rp1,500");
    }

    #[test]
    fn counts_compact_only_when_exact() {
        assert_eq!(compact_count(256_000), "256k");
        assert_eq!(compact_count(1_000_000), "1M");
        assert_eq!(compact_count(131_072), "131072");
        assert_eq!(compact_count(512), "512");
    }

    #[test]
    fn dates_are_utc_calendar_days() {
        assert_eq!(date(1_791_331_200), "2026-10-07");
    }

    #[test]
    fn tables_align_and_never_end_in_spaces() {
        let rows = vec![
            vec!["id".to_string(), "n".to_string(), "x".to_string()],
            vec!["glm".to_string(), "5".to_string(), String::new()],
        ];
        assert_eq!(table(&rows, &[false, true]), "id   n  x\nglm  5\n");
    }
}
