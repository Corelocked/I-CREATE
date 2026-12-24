use app_shell::BenchScene;
use gpu_renderer::PresentPreference;
use std::time::Duration;

pub const USAGE: &str = "\
usage: i-create [options]

  --fullscreen           cover the whole display
  --present fifo|mailbox swapchain mode (default: fifo)
  --latency 1|2          frames queued for display (default: 2)
  --bench SECONDS        play a scene, print frame timing, then exit
  --scene navigate|draw  what to play (default: navigate)
  --cycle-surface COUNT  after --bench, drop and recreate the window surface COUNT times";

#[derive(Debug)]
pub struct Options {
    pub fullscreen: bool,
    pub present: PresentPreference,
    pub latency: u32,
    pub bench: Option<Duration>,
    pub scene: BenchScene,
    pub cycles: u32,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            fullscreen: false,
            present: PresentPreference::Fifo,
            // Depth 1 drops the odd frame even when the CPU needs under 2 ms.
            latency: 2,
            bench: None,
            scene: BenchScene::Navigate,
            cycles: 0,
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
                "--cycle-surface" => options.cycles = args.next()?.parse().ok()?,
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
        let o = parse("--fullscreen --present mailbox --latency 1 --bench 5 --cycle-surface 20")
            .unwrap();
        assert!(o.fullscreen);
        assert_eq!(o.present, PresentPreference::Mailbox);
        assert_eq!(o.latency, 1);
        assert_eq!((o.bench, o.cycles), (Some(Duration::from_secs(5)), 20));
        assert!(parse("").is_ok());
        for bad in [
            "--bench",
            "--bench 0",
            "--bench x",
            "--latency 3",
            "--nope",
            "--scene x",
            "--cycle-surface 3",
        ] {
            assert!(parse(bad).is_err(), "{bad} was accepted");
        }
    }
}
