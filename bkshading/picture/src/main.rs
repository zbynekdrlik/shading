//! `bkshading-picture` (shading#82): takes vswitcher's picture for shading from the graphics card,
//! encodes it there and gives it to the shading service over a unix socket; and the small pictures of
//! all cameras, raw, over another one (shading#109).

#[cfg(target_os = "linux")]
mod program {
    use std::path::PathBuf;

    use std::convert::Infallible;

    use anyhow::Result;
    use bkshading_picture::card::{draw, give_previews, TestPicture};
    use bkshading_picture::DEFAULT_SOCKET;
    use clap::{Args, Parser, Subcommand, ValueEnum};
    use wstack_view::card::card_share::{ShareName, DEFAULT_BASE};
    use wstack_view::card::{run as give_picture, Gpu, Source};
    use wstack_view::message::Codec;
    use wstack_view::Rates;

    /// The shading picture from the graphics card to the shading service (shading#82).
    #[derive(Parser)]
    #[command(name = "bkshading-picture", version)]
    struct Program {
        #[command(subcommand)]
        what: What,
    }

    #[derive(Subcommand)]
    enum What {
        /// Encode a share's picture for the service, while somebody watches.
        Serve(Serve),
        /// Draw a moving test picture with its number into a share, where vswitcher does not run.
        TestPicture(Draw),
    }

    #[derive(Args)]
    struct Serve {
        /// The share to take the picture from.
        #[arg(long, default_value = "vswitcher/shading")]
        share: String,
        /// The directory the shares are in.
        #[arg(long, value_name = "DIR", default_value = DEFAULT_BASE)]
        share_base: PathBuf,
        /// Where the service connects; the same picture in fewer bits is on `picture-small.sock`
        /// beside it (shading#118). Its user must be in this program's group.
        #[arg(long, value_name = "FILE", default_value = DEFAULT_SOCKET)]
        socket: PathBuf,
        /// The share with one source large, for the page `/view-big` (shading#150). It is encoded as
        /// `--share` is, only while somebody watches it.
        #[arg(long, value_name = "SHARE", default_value = "vswitcher/shading-big")]
        big_share: String,
        /// Where the service gets it. Default: `big.sock` beside `--socket`.
        #[arg(long, value_name = "FILE")]
        big_socket: Option<PathBuf>,
        /// The share with all cameras small, for the previews of the panel (shading#109).
        #[arg(long, value_name = "SHARE", default_value = "vswitcher/previews")]
        previews_share: String,
        /// Where the service gets them. Default: `previews.sock` beside `--socket`.
        #[arg(long, value_name = "FILE")]
        previews_socket: Option<PathBuf>,
        #[arg(long, value_enum, default_value_t = Kind::H264)]
        codec: Kind,
        /// The bit rate in Mbit/s.
        #[arg(long, value_name = "MBIT", default_value_t = 60, value_parser = clap::value_parser!(u32).range(1..=120))]
        bit_rate: u32,
        /// Pictures a second, as the writer draws them.
        #[arg(long, value_name = "N", default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=240))]
        frame_rate: u32,
    }

    #[derive(Clone, Copy, ValueEnum)]
    enum Kind {
        H264,
        #[value(alias = "h265")]
        Hevc,
    }

    #[derive(Args)]
    struct Draw {
        /// The share to draw into. Never vswitcher's own while it runs: a name has one writer.
        #[arg(long, default_value = "bkshading/test")]
        share: String,
        /// The directory the shares are in.
        #[arg(long, value_name = "DIR", default_value = DEFAULT_BASE)]
        share_base: PathBuf,
        /// The number of the group that may read the share beside this program's user.
        #[arg(long, value_name = "GID")]
        share_gid: Option<u32>,
        #[arg(long, default_value_t = 2560)]
        width: u32,
        #[arg(long, default_value_t = 1440)]
        height: u32,
        /// Pictures a second.
        #[arg(long, value_name = "N", default_value_t = 30, value_parser = clap::value_parser!(u32).range(1..=240))]
        frame_rate: u32,
    }

    /// Another picture of this program, on a thread of its own. Its error ends the program as one of
    /// the main picture does: systemd starts everything again.
    fn beside_the_picture(
        name: &str,
        give: impl FnOnce() -> anyhow::Error + Send + 'static,
    ) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                eprintln!("Error: {:#}", give());
                std::process::exit(1);
            })?;
        Ok(())
    }

    /// Runs until something is wrong.
    pub fn run() -> Result<Infallible> {
        tracing_subscriber::fmt()
            .with_env_filter(
                tracing_subscriber::EnvFilter::try_from_default_env()
                    .unwrap_or_else(|_| "info".into()),
            )
            .with_writer(std::io::stderr)
            .init();
        match Program::parse().what {
            What::Serve(a) => {
                let share = ShareName::under(&a.share_base, &a.share)?;
                let previews = ShareName::under(&a.share_base, &a.previews_share)?;
                let beside = || a.socket.with_file_name("previews.sock");
                let previews_socket = a.previews_socket.unwrap_or_else(beside);
                let big = ShareName::under(&a.share_base, &a.big_share)?;
                let beside = || a.socket.with_file_name("big.sock");
                let big_socket = a.big_socket.unwrap_or_else(beside);
                let source = |share, socket| {
                    let mut source = Source::new(share, socket);
                    source.codec = match a.codec {
                        Kind::H264 => Codec::H264,
                        Kind::Hevc => Codec::H265,
                    };
                    source.pictures = a.frame_rate;
                    // the steps for a narrow line are the ones of the service
                    let steps = Rates::default();
                    source.rates = Rates::new(a.bit_rate * 1_000_000, &steps.steps()[1..]);
                    source
                };
                let (multiview, big) = (source(share, a.socket.clone()), source(big, big_socket));
                let gpu = Gpu::open()?;
                beside_the_picture("previews", move || {
                    let Err(e) = give_previews(&gpu, &previews, &previews_socket);
                    e
                })?;
                beside_the_picture("big", move || {
                    let Err(e) = give_picture(&big);
                    e.into()
                })?;
                let Err(e) = give_picture(&multiview);
                Err(e.into())
            }
            What::TestPicture(a) => {
                let share = ShareName::under(a.share_base, &a.share)?;
                let picture = TestPicture {
                    width: a.width,
                    height: a.height,
                    pictures: a.frame_rate,
                    group: a.share_gid,
                };
                let say = || tracing::info!(share = share.as_str(), ?picture, "drawing");
                draw(&Gpu::open()?, &share, picture, say)
            }
        }
    }
}

#[cfg(target_os = "linux")]
fn main() -> anyhow::Result<std::convert::Infallible> {
    program::run()
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("bkshading-picture runs on Linux only");
    std::process::exit(1);
}
