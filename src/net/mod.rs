//! Questions to databases on the internet. "Not there" and "could not ask" are
//! different answers, and every request ends in time.

pub mod accuraterip;
pub mod coverart;
pub mod ctdb;
pub mod musicbrainz;
pub mod offsets;

use std::io::Read;
use std::time::Duration;

/// `MusicBrainz` asks for a way to reach the makers of an app.
const AGENT: &str = concat!(
    "riprust/",
    env!("CARGO_PKG_VERSION"),
    " ( ",
    env!("CARGO_PKG_REPOSITORY"),
    " )"
);
/// `MusicBrainz` turns away every second request when it is busy, which is often.
const TRIES: u32 = 8;
/// Seconds until the next try, if the server does not say. More than one a second
/// is not allowed.
const PAUSE: u64 = 2;

/// The answer of a database.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum Found<T> {
    /// Switched off, or there was no need to ask.
    #[default]
    NotAsked,
    Yes(T),
    No,
    /// Why there is no answer.
    Failed(String),
}

impl<T> Found<T> {
    pub fn get(&self) -> Option<&T> {
        match self {
            Self::Yes(value) => Some(value),
            _ => None,
        }
    }

    fn from_answer(
        answer: Result<Option<Vec<u8>>, String>,
        parse: impl FnOnce(&[u8]) -> Result<Option<T>, String>,
    ) -> Self {
        match answer.and_then(|data| data.map_or(Ok(None), |data| parse(&data))) {
            Ok(Some(value)) => Self::Yes(value),
            Ok(None) => Self::No,
            Err(problem) => Self::Failed(problem),
        }
    }
}

/// Fetches an address, `None` if there is nothing. Asks busy servers again.
fn get(url: &str, limit: u64) -> Result<Option<Vec<u8>>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .timeout_connect(Some(Duration::from_secs(10)))
        .timeout_global(Some(Duration::from_secs(40)))
        .http_status_as_error(false)
        .user_agent(AGENT)
        .build()
        .into();
    let host = url.split('/').nth(2).unwrap_or(url);
    let (mut problem, mut pause) = (String::new(), 0);
    for _ in 0..TRIES {
        std::thread::sleep(Duration::from_secs(pause));
        pause = PAUSE;
        let mut response = match agent.get(url).call() {
            Ok(response) => response,
            Err(e) => {
                problem = format!("{host} cannot be reached: {e}");
                // Without a network, waiting does not help.
                if matches!(e, ureq::Error::HostNotFound | ureq::Error::Io(_)) {
                    break;
                }
                continue;
            }
        };
        match response.status().as_u16() {
            200..=299 => {
                let mut data = Vec::new();
                let body = response.body_mut().as_reader();
                match body.take(limit + 1).read_to_end(&mut data) {
                    Ok(_) if data.len() as u64 > limit => {
                        return Err(format!("{host} sent far too much"));
                    }
                    Ok(_) => return Ok(Some(data)),
                    Err(e) => problem = format!("the answer of {host} broke off: {e}"),
                }
            }
            404 | 410 => return Ok(None),
            status @ (429 | 500..=599) => {
                problem = format!("{host} is busy (error {status})");
                let wish = response.headers().get("retry-after");
                let wish = wish.and_then(|w| w.to_str().ok()?.parse().ok());
                pause = wish.unwrap_or(PAUSE).clamp(1, 10);
            }
            status => return Err(format!("{host} answered with error {status}")),
        }
    }
    Err(problem)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;
    use std::net::TcpListener;

    /// Answers one request after the other with the given texts.
    fn server(answers: Vec<&'static str>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        std::thread::spawn(move || {
            for answer in answers {
                let (mut stream, _) = listener.accept().unwrap();
                let _ = stream.read(&mut [0; 4096]);
                let _ = stream.write_all(answer.as_bytes());
            }
        });
        format!("http://{address}/x")
    }

    #[test]
    fn a_busy_server_is_not_a_missing_entry() {
        let busy =
            "HTTP/1.1 503 Busy\r\nRetry-After: 1\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let missing = "HTTP/1.1 404 No\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        let found = "HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi";
        assert_eq!(get(&server(vec![missing]), 10), Ok(None));
        assert_eq!(
            get(&server(vec![busy, found]), 10),
            Ok(Some(b"hi".to_vec()))
        );
        assert!(
            get(&server(vec![found]), 1)
                .unwrap_err()
                .contains("too much")
        );
        let forbidden = "HTTP/1.1 403 No\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
        assert!(
            get(&server(vec![forbidden]), 1)
                .unwrap_err()
                .contains("403")
        );
    }

    #[test]
    fn an_unreachable_server_fails_soon() {
        // Nothing listens on a port that was just closed.
        let address = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap();
        assert!(get(&format!("http://{address}/"), 10).is_err());
    }

    #[test]
    fn says_who_is_asking() {
        assert!(
            AGENT.ends_with(" ( https://github.com/johnykvsky/riprust )"),
            "{AGENT}"
        );
    }

    /// Run by hand: `cargo test -- --ignored real_servers`.
    #[test]
    #[ignore = "needs the internet"]
    fn the_real_servers_still_answer_as_expected() {
        let starts = [
            0, 22965, 42015, 59865, 79362, 101_410, 118_607, 136_455, 159_342, 175_917, 198_725,
        ];
        let toc = crate::disc::tests::toc(1, &starts, 221_642);
        let database = accuraterip::look_up(&toc);
        assert_eq!(database.get().map(|d| d.0.len()), Some(11), "{database:?}");
        assert!(matches!(ctdb::look_up(&toc), Found::Yes(_)));
        let Found::Yes(releases) = musicbrainz::look_up(&toc) else {
            panic!("no releases");
        };
        let release = &releases[0];
        assert_eq!(release.tracks.len(), 11, "{release:?}");
        println!("{} - {} ({})", release.artist, release.title, release.date);
        println!("cover: {:?}", coverart::look_up(&release.id, "front", 500));
        assert_eq!(offsets::look_up("PIONEER BD-RW BDR-209D"), Found::Yes(667));
        assert_eq!(offsets::look_up("HL-DT-ST DVDRAM GH24NSD1"), Found::Yes(6));
        assert_eq!(offsets::look_up("NOBODY MADE THIS"), Found::No);
        // A disc that nobody has.
        let toc = crate::disc::tests::toc(1, &[0, 1234, 5678], 9999);
        assert_eq!(
            (accuraterip::look_up(&toc), ctdb::look_up(&toc)),
            (Found::No, Found::No)
        );
    }
}
