//! The service's HTTPS line in the top bar (shading#41): one Slovak line from `Aggregate.tls`.
//! The line is for the operator ("is the secure address fine, until when"); the technical reason
//! (English, from the service) goes into the tooltip only. A narrow bar cuts the line with an
//! ellipsis, so the tooltip repeats it.

use bkshading_proto::wire::TlsStatus;

/// The line, whether it is a warning, and the tooltip.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TlsLine {
    pub text: String,
    pub bad: bool,
    pub title: String,
}

/// `days` since 1970-01-01 as (year, month, day) in the proleptic Gregorian calendar (Howard
/// Hinnant's `civil_from_days`).
pub fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + i64::from(month <= 2);
    (year, month, day)
}

/// A Unix time as the Slovak date `4. 3. 2027` (UTC day).
pub fn sk_date(unix_secs: i64) -> String {
    let (y, m, d) = civil_from_days(unix_secs.div_euclid(86_400));
    format!("{d}. {m}. {y}")
}

/// The line for `tls`.
pub fn tls_line(tls: &TlsStatus) -> TlsLine {
    let detail = tls.last_error.clone().unwrap_or_default();
    let (text, bad) = match (tls.serving, tls.not_after) {
        (true, Some(end)) if tls.last_error.is_none() => {
            (format!("HTTPS platí do {}", sk_date(end)), false)
        }
        (true, Some(end)) => (
            format!("HTTPS platí do {}, obnova zlyháva", sk_date(end)),
            true,
        ),
        _ if tls.last_error.is_some() => ("HTTPS nebeží".to_string(), true),
        _ => ("HTTPS sa spúšťa".to_string(), true),
    };
    // The whole line again (a narrow bar cuts it with an ellipsis), then the name and the reason.
    let title = if detail.is_empty() {
        format!("{text} — {}", tls.name)
    } else {
        format!("{text} — {}: {detail}", tls.name)
    };
    TlsLine { text, bad, title }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn status(serving: bool, not_after: Option<i64>, error: Option<&str>) -> TlsStatus {
        TlsStatus {
            name: "shading.newlevel.media".into(),
            serving,
            not_after,
            last_attempt: None,
            last_error: error.map(str::to_string),
        }
    }

    #[test]
    fn dates_are_slovak_utc_days() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(-1), (1969, 12, 31));
        assert_eq!(civil_from_days(11_016), (2000, 2, 29));
        assert_eq!(sk_date(1_804_032_000), "3. 3. 2027");
        assert_eq!(sk_date(1_804_032_000 + 86_399), "3. 3. 2027");
        assert_eq!(sk_date(1_798_502_400), "29. 12. 2026");
    }

    #[test]
    fn a_served_certificate_shows_its_end() {
        let line = tls_line(&status(true, Some(1_804_032_000), None));
        assert_eq!(line.text, "HTTPS platí do 3. 3. 2027");
        assert!(!line.bad);
        assert_eq!(
            line.title,
            "HTTPS platí do 3. 3. 2027 — shading.newlevel.media"
        );
    }

    #[test]
    fn a_failing_renewal_warns_and_keeps_the_reason_in_the_tooltip() {
        let line = tls_line(&status(true, Some(1_804_032_000), Some("HTTP 500")));
        assert_eq!(line.text, "HTTPS platí do 3. 3. 2027, obnova zlyháva");
        assert!(line.bad);
        assert_eq!(
            line.title,
            "HTTPS platí do 3. 3. 2027, obnova zlyháva — shading.newlevel.media: HTTP 500"
        );
    }

    #[test]
    fn no_served_certificate_says_https_is_not_running() {
        let line = tls_line(&status(
            false,
            None,
            Some("the HTTPS port 0.0.0.0:443 cannot be bound"),
        ));
        assert_eq!(line.text, "HTTPS nebeží");
        assert!(line.bad);
        assert!(line.title.ends_with("cannot be bound"), "{}", line.title);
        let starting = tls_line(&status(false, None, None));
        assert_eq!(starting.text, "HTTPS sa spúšťa");
        assert!(starting.bad);
        // A port taken after a certificate was stored: not served, whatever the end says.
        let taken = tls_line(&status(false, Some(1_804_032_000), Some("port taken")));
        assert_eq!(taken.text, "HTTPS nebeží");
    }
}
