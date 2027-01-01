//! Parse server-advertised policy windows. The shared publish and poll
//! limiters enforce the Open Cloud ceilings across all jobs and retries.
//! https://create.roblox.com/docs/cloud/reference/features/assets

#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReportedWindow {
    pub(super) requests: u64,
    pub(super) window_seconds: u64,
}

#[derive(Default)]
pub(super) struct ReportedLimit {
    pub(super) count: Option<u64>,
    pub(super) normalized: Option<String>,
    pub(super) windows: Vec<ReportedWindow>,
}

impl ReportedLimit {
    /// A bare quota or a countdown to reset does not identify a window.
    pub(super) fn parse(headers: &reqwest::header::HeaderMap) -> Self {
        let mut result = Self::default();
        for value in headers.get_all("x-ratelimit-limit") {
            let Ok(raw) = value.to_str() else { continue };
            for policy in raw.split(',') {
                let mut parts = policy.split(';').map(str::trim);
                let Some(requests) = parts.next().and_then(|v| v.parse::<u64>().ok()) else {
                    continue;
                };
                result.count.get_or_insert(requests);
                let duration = parts.find_map(|part| {
                    let (key, value) = part.split_once('=')?;
                    key.trim()
                        .eq_ignore_ascii_case("w")
                        .then(|| value.trim().parse::<u64>().ok())
                        .flatten()
                });
                // Reconstruct only numbers and the supported window parameter.
                // Unknown parameters never reach the shareable response log.
                let normalized = result.normalized.get_or_insert_with(String::new);
                if !normalized.is_empty() {
                    normalized.push_str(", ");
                }
                normalized.push_str(&requests.to_string());
                if let Some(window_seconds) = duration.filter(|&s| s > 0) {
                    normalized.push_str(";w=");
                    normalized.push_str(&window_seconds.to_string());
                    let window = ReportedWindow { requests, window_seconds };
                    if !result.windows.contains(&window) {
                        result.windows.push(window);
                    }
                }
            }
        }
        result
    }
}

impl std::fmt::Display for ReportedLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.windows.is_empty() {
            if let Some(count) = self.count {
                return write!(f, "{count} requests (window unspecified)");
            }
        }
        for (index, &ReportedWindow { requests, window_seconds }) in self.windows.iter().enumerate()
        {
            if index > 0 {
                write!(f, ", ")?;
            }
            write!(
                f,
                "{requests} requests per {window_seconds}s ({:.2} requests/s on average)",
                requests as f64 / window_seconds as f64
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uses_reported_windows_without_guessing_the_time_unit() {
        let mut headers = reqwest::header::HeaderMap::new();
        assert_eq!(ReportedLimit::parse(&headers).count, None);
        headers.insert("x-ratelimit-limit", "120, 120;w=60, 120;w=60".parse().expect("limit"));
        assert_eq!(
            ReportedLimit::parse(&headers).to_string(),
            "120 requests per 60s (2.00 requests/s on average)"
        );
        headers.insert("x-ratelimit-limit", "50".parse().expect("limit"));
        headers.insert("x-ratelimit-reset", "5".parse().expect("seconds"));
        assert_eq!(ReportedLimit::parse(&headers).to_string(), "50 requests (window unspecified)");
    }
}
