//! Which music app the station plays (modified build): Spotify, the default, or iTunes with `player = itunes` in
//! vi_radio.toml. Read once per process (the game's, and the exit guard's rundll32), so a change needs a game restart.
use std::sync::OnceLock;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Player { Spotify, Itunes }

pub fn get() -> Player {
    static P: OnceLock<Player> = OnceLock::new();
    *P.get_or_init(|| parse(&std::fs::read_to_string(crate::our_dir().join("vi_radio.toml")).unwrap_or_default()))
}

pub fn itunes() -> bool { get() == Player::Itunes }

/// `player = itunes` (any case and spacing, quotes allowed, `#` comments; the last line wins); anything else is Spotify.
pub fn parse(toml: &str) -> Player {
    let v = toml.lines().rev().find_map(|l| {
        let l: String = l.split('#').next().unwrap_or("").chars().filter(|c| !c.is_whitespace()).collect::<String>().to_ascii_lowercase();
        l.strip_prefix("player=").map(|v| v.trim_matches('"').to_string())
    });
    match v.as_deref() { Some("itunes") | Some("applemusic") | Some("apple_music") => Player::Itunes, _ => Player::Spotify }
}

impl Player {
    /// The app's process (its audio is captured, its volume lowered).
    pub fn exe(self) -> &'static str { match self { Player::Spotify => "Spotify.exe", Player::Itunes => "iTunes.exe" } }
    /// The station's name on the wheel, and the song text before the first song.
    pub fn station(self) -> &'static str { match self { Player::Spotify => "Spotify", Player::Itunes => "Apple Music" } }
    pub fn app(self) -> &'static str { match self { Player::Spotify => "Spotify", Player::Itunes => "iTunes" } }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn parses_the_setting() {
        assert_eq!(parse(""), Player::Spotify);
        assert_eq!(parse("player = itunes\n"), Player::Itunes);
        assert_eq!(parse("Player = \"iTunes\"  # mine"), Player::Itunes);
        assert_eq!(parse("player = apple_music"), Player::Itunes);
        assert_eq!(parse("player = itunes\nplayer = spotify"), Player::Spotify);
        assert_eq!(parse("# player = itunes"), Player::Spotify);
        assert_eq!(parse("player_x = itunes"), Player::Spotify);
    }
}
