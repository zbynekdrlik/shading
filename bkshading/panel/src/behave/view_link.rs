//! Where the panel's button opens the page `/view` (shading#82). A browser decodes the picture only
//! on a secure page, so a panel that is open over plain http or at a bare address leads to the
//! service's `[tls]` name.

use bkshading_proto::wire::ViewLink;

use crate::view::PATH;

/// The address to open from a panel at `protocol` (`http:`, `https:`) and `hostname`.
pub fn view_url(protocol: &str, hostname: &str, link: &ViewLink) -> String {
    // an IPv6 address stands in brackets
    let is_address = hostname.starts_with('[') || hostname.parse::<std::net::Ipv4Addr>().is_ok();
    let stays = protocol == "https:" && !is_address;
    let secure = link.secure_url.clone().filter(|_| !stays);
    secure.unwrap_or_else(|| PATH.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_page_at_an_https_name_stays_where_it_is() {
        let url = "https://shading.example.org/view";
        let tls = ViewLink {
            secure_url: Some(url.into()),
            ..ViewLink::default()
        };
        assert_eq!(view_url("http:", "strih.lan", &tls), url);
        assert_eq!(view_url("http:", "10.0.0.5", &tls), url);
        assert_eq!(view_url("https:", "10.0.0.5", &tls), url);
        assert_eq!(view_url("https:", "[fd00::5]", &tls), url);
        assert_eq!(view_url("https:", "shading.example.org", &tls), "/view");
        let none = ViewLink::default();
        assert_eq!(view_url("http:", "10.0.0.5", &none), "/view");
    }
}
