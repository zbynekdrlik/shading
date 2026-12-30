//! Where the panel's button opens the page `/view` (shading#82). A browser decodes the picture only
//! on a secure page, so a panel that is open over plain http or at a bare address leads to the
//! service's `[tls]` name.

use bkshading_proto::wire::ViewLink;

/// One of the pages with a picture from the switcher: where it is, and where the service has what it
/// shows.
#[derive(Debug, PartialEq, Eq)]
pub struct ViewPlace {
    pub path: &'static str,
    /// The window's name: a panel that was loaded again finds it by this.
    pub window: &'static str,
    pub title: &'static str,
    pub picture: &'static str,
    pub layout: &'static str,
    pub command: &'static str,
    /// Of the program (shading#148), in one window only: in both it would play twice.
    pub sound: Option<&'static str>,
}

/// The cameras beside each other (shading#82).
pub static MULTIVIEW: ViewPlace = ViewPlace {
    path: "/view",
    window: "shading-view",
    title: "Shading — obraz zo strižne",
    picture: "/api/view/ws",
    layout: "/api/view/layout",
    command: "/api/view/command",
    sound: Some("/api/view/listen"),
};

/// One source, large (shading#150). Its path has one level, like the other's: the links in
/// `index.html` are relative.
pub static BIG: ViewPlace = ViewPlace {
    path: "/view-big",
    window: "shading-view-big",
    title: "Shading — veľký obraz",
    picture: "/api/view-big/ws",
    layout: "/api/view-big/layout",
    command: "/api/view-big/command",
    sound: None,
};

/// The page at this path, `None` for the panel's own.
pub fn at(path: &str) -> Option<&'static ViewPlace> {
    [&MULTIVIEW, &BIG].into_iter().find(|p| p.path == path)
}

/// The address to open from a panel at `protocol` (`http:`, `https:`) and `hostname`.
pub fn view_url(protocol: &str, hostname: &str, link: &ViewLink, place: &ViewPlace) -> String {
    // an IPv6 address stands in brackets
    let is_address = hostname.starts_with('[') || hostname.parse::<std::net::Ipv4Addr>().is_ok();
    let stays = protocol == "https:" && !is_address;
    let secure = link.secure_url.clone().filter(|_| !stays);
    // the service names the multiview; the other page is beside it
    let base = secure
        .as_deref()
        .and_then(|s| s.strip_suffix(MULTIVIEW.path));
    format!("{}{}", base.unwrap_or_default(), place.path)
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
        let from = |protocol, name, link| view_url(protocol, name, link, &MULTIVIEW);
        assert_eq!(from("http:", "strih.lan", &tls), url);
        assert_eq!(from("http:", "10.0.0.5", &tls), url);
        assert_eq!(from("https:", "10.0.0.5", &tls), url);
        assert_eq!(from("https:", "[fd00::5]", &tls), url);
        assert_eq!(from("https:", "shading.example.org", &tls), "/view");
        let none = ViewLink::default();
        assert_eq!(from("http:", "10.0.0.5", &none), "/view");
        let big = "https://shading.example.org/view-big";
        assert_eq!(view_url("http:", "strih.lan", &tls, &BIG), big);
        assert_eq!(view_url("http:", "10.0.0.5", &none, &BIG), "/view-big");
    }

    #[test]
    fn each_page_is_found_by_its_path() {
        assert_eq!(at("/view"), Some(&MULTIVIEW));
        assert_eq!(at("/view-big"), Some(&BIG));
        assert_eq!(at("/"), None);
    }
}
