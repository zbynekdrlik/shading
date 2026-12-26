//! The page `/view` (shading#82): what it says in Slovak when there is no picture. The picture itself,
//! and why there is none, is `wstack_view`'s (shading#126).

use wstack_view::rules::Why;

/// A word for tests, and the sentence.
pub fn notice(why: Why) -> (&'static str, &'static str) {
    match why {
        Why::NotSecure => (
            "insecure",
            "Táto stránka nie je otvorená cez https, a tak na nej prehliadač obraz nedekóduje. \
             Otvor ju na adrese, ktorá začína https://",
        ),
        Why::NoDecoder => (
            "no-webcodecs",
            "Tento prehliadač nevie obraz dekódovať (nemá WebCodecs). Otvor stránku v Chrome.",
        ),
        Why::OtherVersion => (
            "other-release",
            "Služba má inú verziu ako táto stránka. Načítaj stránku znova.",
        ),
        Why::Connecting => ("connecting", "Pripájam sa…"),
        Why::NoServer => ("no-service", "Bez spojenia so službou. Skúšam znova…"),
        Why::NotLoggedIn => (
            "not-logged-in",
            "Prihlásenie na túto stránku skončilo. Načítaj ju znova.",
        ),
        Why::NotThere => (
            "not-set-up",
            "Táto služba nemá nastavený obraz zo strižne (vswitcher).",
        ),
        Why::Starting => ("starting", "Čakám na obraz…"),
        Why::NoProgram => (
            "no-program",
            "Na strižni nebeží program, ktorý obraz posiela (bkshading-picture).",
        ),
        Why::NoWriter => (
            "no-writer",
            "Strižňa teraz obraz netvorí: vswitcher nebeží alebo ho nemá zapnutý.",
        ),
        Why::Refused => (
            "refused",
            "Obraz na strižni je, ale nedá sa prevziať z grafickej karty.",
        ),
        Why::Off => ("service-off", "Shading je vypnutý, preto nejde ani obraz."),
        Why::NotThisCodec => (
            "codec",
            "Tento prehliadač nevie dekódovať formát, v ktorom obraz chodí. Otvor stránku v Chrome.",
        ),
        Why::Stalled => ("stalled", "Obraz stojí, nové snímky nechodia."),
    }
}
