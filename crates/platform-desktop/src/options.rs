use app_shell::BenchScene;
use gpu_renderer::PresentPreference;
use std::path::PathBuf;
use std::time::Duration;

pub const USAGE: &str = "\
usage: icreate [options] [file]

  --fullscreen           cover the whole display
  --tablet               the interface for tablets, to try it with a mouse
  --present fifo|mailbox swapchain mode (default: fifo)
  --latency 1|2          frames queued for display (default: 2)
  --bench SECONDS        play a scene, print frame timing, then exit
  --scene navigate|draw  what to play (default: navigate)
  --layers COUNT         full layers to stack up for --bench (default: 1)
  --cycle-surface COUNT  after --bench, drop and recreate the window surface COUNT times";

#[derive(Debug)]
pub struct Options {
    pub fullscreen: bool,
    pub tablet: bool,
    pub present: PresentPreference,
    pub latency: u32,
    pub bench: Option<Duration>,
    pub scene: BenchScene,
    pub layers: usize,
    pub cycles: u32,
    pub file: Option<PathBuf>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            fullscreen: false,
            tablet: false,
            present: PresentPreference::Fifo,
            // Depth 1 drops the odd frame even when the CPU needs under 2 ms.
            latency: 2,
            bench: None,
            scene: BenchScene::Navigate,
            layers: 1,
            cycles: 0,
            file: None,
        }
    }
}

impl Options {
    pub fn parse(args: impl Iterator<Item = String>) -> Result<Self, String> {
        Self::try_parse(args)
            .filter(|o| o.cycles == 0 || o.bench.is_some())
            .ok_or_else(|| USAGE.to_string())
    }

    fn try_parse(mut args: impl Iterator<Item = String>) -> Option<Self> {
        let mut options = Self::default();
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--fullscreen" => options.fullscreen = true,
                "--tablet" => options.tablet = true,
                "--present" => {
                    options.present = match args.next()?.as_str() {
                        "fifo" => PresentPreference::Fifo,
                        "mailbox" => PresentPreference::Mailbox,
                        _ => return None,
                    }
                }
                "--latency" => {
                    options.latency = args.next()?.parse().ok().filter(|n| (1..=2).contains(n))?;
                }
                "--bench" => {
                    let seconds = args.next()?.parse().ok().filter(|&s| s > 0)?;
                    options.bench = Some(Duration::from_secs(seconds));
                }
                "--scene" => {
                    options.scene = match args.next()?.as_str() {
                        "navigate" => BenchScene::Navigate,
                        "draw" => BenchScene::Draw,
                        _ => return None,
                    }
                }
                "--layers" => {
                    options.layers = args
                        .next()?
                        .parse()
                        .ok()
                        .filter(|n| (1..=100).contains(n))?;
                }
                "--cycle-surface" => options.cycles = args.next()?.parse().ok()?,
                file if !file.starts_with("--") && options.file.is_none() => {
                    options.file = Some(file.into());
                }
                _ => return None,
            }
        }
        Some(options)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &str) -> Result<Options, String> {
        Options::parse(args.split_whitespace().map(String::from))
    }

    #[test]
    fn parses_and_rejects() {
        let o = parse(
            "--fullscreen --tablet --present mailbox --latency 1 --bench 5 --cycle-surface 20",
        )
        .unwrap();
        assert!(o.fullscreen && o.tablet);
        assert_eq!(o.present, PresentPreference::Mailbox);
        assert_eq!(o.latency, 1);
        assert_eq!((o.bench, o.cycles), (Some(Duration::from_secs(5)), 20));
        assert!(parse("").unwrap().file.is_none());
        assert_eq!(parse("a.icreate").unwrap().file, Some("a.icreate".into()));
        for bad in [
            "--bench",
            "--bench 0",
            "--bench x",
            "--latency 3",
            "--nope",
            "one two",
            "--scene x",
            "--layers 0",
            "--cycle-surface 3",
        ] {
            assert!(parse(bad).is_err(), "{bad} was accepted");
        }
    }
}
