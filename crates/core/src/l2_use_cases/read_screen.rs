//! Read a pane after the same owner check a write uses, so a stale row never shows the
//! screen of another process.
use super::{
    boundaries::{Session, TerminalGateway},
    open_terminal::{live_session, still_there},
};
use crate::l1_entities::{failure::Failure, safety::Safety};

pub struct Screen<Row> {
    pub session: Session<Row>,
    pub text: String,
    /// The marker of an open prompt, or nothing.
    pub prompt: String,
}

pub async fn read_screen<Gateways: TerminalGateway>(
    gateways: &Gateways,
    safety: &Safety<'_>,
    id: &str,
    host: Option<&str>,
    pane: Option<&str>,
) -> Result<Screen<Gateways::Row>, Failure> {
    let session = live_session(gateways, id, host).await?;
    // The page may not know the host or the pane yet, and then it sends an empty name.
    let named = |name: &&str| !name.is_empty();
    still_there(&session, host.filter(named), pane.filter(named))?;
    let terminal = gateways.terminal(&session)?;
    gateways.verify_owner(&terminal).await?;
    let text = gateways.look_in_color(&terminal).await?;
    let prompt = safety.open_prompt(&text).unwrap_or_default().to_owned();
    Ok(Screen {
        session,
        text,
        prompt,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::l2_use_cases::stand_ins::{Console, run, safety};

    fn read(console: &Console, host: &str, pane: &str) -> Result<Screen<()>, Failure> {
        let safety = safety(true);
        run(read_screen(console, &safety, "s1", Some(host), Some(pane)))
    }

    #[test]
    fn a_screen_comes_only_from_the_pane_on_the_page() {
        let console = Console {
            screens: vec!["Do you want to run it?"],
            ..Console::default()
        };
        for (host, pane) in [("Local", "%2"), ("Other", "%1")] {
            assert_eq!(read(&console, host, pane).err().unwrap().code, "stale");
        }
        assert_eq!(console.steps(), ["find", "find"]);

        let screen = read(&console, "", "").ok().unwrap();
        assert_eq!(screen.prompt, "Do you want");
        assert_eq!(console.steps()[2..], ["find", "owner", "look"]);
    }

    #[test]
    fn a_pane_that_lost_its_agent_shows_nothing() {
        let console = Console {
            broken: "owner",
            ..Console::default()
        };
        assert_eq!(read(&console, "Local", "%1").err().unwrap().code, "stale");
        assert_eq!(console.steps(), ["find", "owner"]);
    }
}
