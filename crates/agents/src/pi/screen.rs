//! What the terminal of Pi shows: its input box, or a menu in the place of the box.
//!
//! Pi draws a cursor of its own as one inverse letter, and the box stands between two rules.
//! A list of choices has no such letter, and the cursor of the terminal then stands anywhere.
use crate::screen::{Cell, Screen, letters};
use rc_troll_core::l1_entities::input_box::Draft;

/// The shortest rule. A pane is wider than this.
const RULE: usize = 10;
/// The marks before the chosen row of a list.
const CHOSEN: [&str; 2] = ["→ ", "› "];
/// A theme can put this mark and at least one space before the text of the box.
const MARK: char = '›';

pub(super) fn draft(screen: &Screen) -> Draft {
    if shows_menu(screen) || !has_cursor(screen) {
        return Draft::Unreadable;
    }
    let Some((top, bottom)) = rules_around_cursor(screen) else {
        return Draft::Unreadable;
    };
    let rows = screen.rows();
    // The upper rule tells how many rows of a long text are above it, in a pane of any height.
    let scrolled = letters(&rows[top]).contains('↑') || letters(&rows[bottom]).contains('↓');
    let is_blank = bottom - top == 2 && is_blank(screen.cursor_row(), screen.cursor().0);
    if is_blank && !scrolled {
        Draft::Empty
    } else {
        Draft::Text
    }
}

/// Whether an Enter would choose something. A window that an extension draws in its own way
/// can stay unseen.
pub(super) fn shows_menu(screen: &Screen) -> bool {
    let rows = screen.rows();
    if !has_cursor(screen) {
        return rows[after_upper_rule(rows)..]
            .iter()
            .any(|row| is_chosen(row));
    }
    let below = rows.get(screen.cursor().1 + 1..).unwrap_or_default();
    // The footer stands under the last rule, and it shows names that the user chose.
    let footer = below.iter().rposition(|row| is_rule(row));
    let dialog = &below[..footer.unwrap_or(below.len())];
    // A text that the server pasted ends at the cursor, so its own words are never below it.
    below.iter().any(|row| is_chosen(row)) || dialog.iter().any(|row| names_keys(row))
}

fn has_cursor(screen: &Screen) -> bool {
    screen.cursor_row().iter().any(|cell| cell.inverse)
}

/// The rule can hold words behind its first letters, such as `── Working ───`.
fn is_rule(row: &[Cell]) -> bool {
    let line = letters(row);
    let line = line.trim_end();
    line.chars().count() >= RULE && line.starts_with("──") && line.ends_with('─')
}

fn rules_around_cursor(screen: &Screen) -> Option<(usize, usize)> {
    let (rows, cursor) = (screen.rows(), screen.cursor().1);
    let top = rows[..cursor].iter().rposition(|row| is_rule(row))?;
    let bottom = cursor + 1 + rows[cursor + 1..].iter().position(|row| is_rule(row))?;
    let width = |row: usize| letters(&rows[row]).trim_end().chars().count();
    (width(top) == width(bottom)).then_some((top, bottom))
}

/// The first row under the upper one of the last two rules. A long list can hide its lower one.
fn after_upper_rule(rows: &[Vec<Cell>]) -> usize {
    let mut rules = (0..rows.len()).rev().filter(|row| is_rule(&rows[*row]));
    let last = rules.next();
    rules.next().or(last).map_or(0, |row| row + 1)
}

fn is_blank(row: &[Cell], column: usize) -> bool {
    let text = match row.split_first() {
        // One typed mark in a box without a theme has the cursor right behind it.
        Some((first, text)) if first.letter == MARK && column > 2 => text,
        _ => row,
    };
    text.iter().all(Cell::is_blank)
}

fn is_chosen(row: &[Cell]) -> bool {
    let line = letters(row);
    CHOSEN
        .iter()
        .any(|mark| line.trim_start().starts_with(mark))
}

/// The last row of a dialog names its keys, such as `enter submit  escape/ctrl+c cancel`. A
/// person can choose other keys, but the words for them stay.
fn names_keys(row: &[Cell]) -> bool {
    let line = letters(row);
    let has = |word: &str| line.contains(word);
    has("cancel") && ["submit", "save", "select", "confirm"].into_iter().any(has)
}

#[cfg(test)]
mod tests {
    use crate::find;
    use rc_troll_core::l1_entities::input_box::{Draft, View};

    const RULE: &str = "\x1b[38;5;4m────────────────────";
    const WORKING: &str = "\x1b[38;5;4m── \x1b[1m⠼ Working\x1b[0m ───────";
    const EMPTY: &str = "\x1b[0;7m \x1b[0m          ";
    const THEMED: &str = "\x1b[0m\x1b[38;5;5m› \x1b[39m \x1b[7m \x1b[0m";
    const FOOTER: &str = "\x1b[2m0.0%/200k (auto)  made-up";
    const KEYS: &str = " \x1b[2menter submit\x1b[0m  \x1b[2mescape/ctrl+c cancel\x1b[0m";

    /// The draft and whether a menu is open.
    fn read(rows: &[&str], cursor: (usize, usize)) -> (Draft, bool) {
        let view = View {
            rows: rows.iter().map(|row| (*row).into()).collect(),
            cursor,
            scrolled: false,
        };
        let pi = find("pi").unwrap();
        (pi.draft(&view), pi.shows_menu(&view))
    }

    #[test]
    fn a_blank_row_between_two_rules_is_an_empty_box() {
        for top in [RULE, WORKING] {
            for (input, column) in [(EMPTY, 0), (THEMED, 3), ("\x1b[0m   \x1b[7m \x1b[0m", 3)] {
                let rows = ["Done.", "", top, input, RULE, FOOTER, ""];
                let result = read(&rows, (column, 3));
                assert_eq!(result, (Draft::Empty, false), "{top:?} {input:?}");
            }
        }
    }

    #[test]
    fn text_in_the_box_is_a_draft_wherever_the_cursor_is() {
        for (input, column) in [
            ("\x1b[0mhalf\x1b[7m \x1b[0m", 4),
            ("\x1b[0;7mh\x1b[0malf", 0),
            ("\x1b[0m寫到\x1b[7m一\x1b[0m半", 4),
            ("\x1b[0m› \x1b[39m half\x1b[7m \x1b[0m", 7),
            ("\x1b[0m›\x1b[7m \x1b[0m", 1),
            ("\x1b[0m[paste #1 +40 lines]\x1b[7m \x1b[0m", 20),
        ] {
            let rows = [RULE, input, RULE, FOOTER];
            let result = read(&rows, (column, 1));
            assert_eq!(result, (Draft::Text, false), "{input:?}");
        }
        let lines = [RULE, "\x1b[0mone", "\x1b[7m \x1b[0m", RULE, FOOTER];
        assert_eq!(read(&lines, (0, 2)), (Draft::Text, false));
        // A small pane shows one blank row of a longer text.
        let more = "\x1b[38;5;4m─── ↑ 5 more ───────";
        assert_eq!(
            read(&[more, EMPTY, RULE, FOOTER], (0, 1)),
            (Draft::Text, false)
        );
    }

    /// The message itself may quote a menu. It stands above the cursor.
    #[test]
    fn words_of_a_pasted_message_are_no_menu() {
        let rows = [
            RULE,
            "\x1b[0mThe list shows:",
            "→ alpha",
            "enter submit  escape/ctrl+c cancel\x1b[7m \x1b[0m",
            RULE,
            FOOTER,
        ];
        assert_eq!(read(&rows, (34, 3)), (Draft::Text, false));
    }

    /// The user chose the names of the folder and of the session.
    #[test]
    fn names_in_the_footer_are_no_menu() {
        let folder = "\x1b[2m~/cancel-button • Confirm before you cancel";
        let rows = [RULE, EMPTY, RULE, folder, FOOTER];
        assert_eq!(read(&rows, (0, 1)), (Draft::Empty, false));
    }

    #[test]
    fn a_menu_or_a_dialog_is_no_box() {
        let list = [
            "→ alpha",
            "Done.",
            RULE,
            "",
            " Pick one",
            " → alpha",
            "",
            RULE,
            FOOTER,
        ];
        assert_eq!(read(&list, (19, 7)), (Draft::Unreadable, true));
        let input = [
            RULE,
            "",
            " Name",
            "\x1b[0m> \x1b[7m \x1b[0m",
            "",
            KEYS,
            "",
            RULE,
            FOOTER,
        ];
        assert_eq!(read(&input, (2, 3)), (Draft::Unreadable, true));
        // A dialog for several lines has a box like the one for messages.
        let lines = [
            RULE,
            "",
            " Custom summarization instructions",
            "",
            RULE,
            EMPTY,
            RULE,
            "",
            KEYS,
            "",
            RULE,
            FOOTER,
        ];
        assert_eq!(read(&lines, (0, 5)), (Draft::Unreadable, true));
        let search = [
            RULE,
            "\x1b[0m>\x1b[7m \x1b[0m",
            "",
            "→ made-up",
            RULE,
            FOOTER,
        ];
        assert_eq!(read(&search, (2, 1)), (Draft::Unreadable, true));
        // A long list hides its lower rule, and a tree has a third one.
        let long = ["Fork", RULE, "", "  first", "\x1b[38;5;5m› second", FOOTER];
        assert_eq!(read(&long, (9, 5)), (Draft::Unreadable, true));
        let tree = [
            RULE,
            " Tree",
            " Search:\x1b[7m \x1b[0m",
            RULE,
            "  a",
            "› b",
            RULE,
        ];
        assert_eq!(read(&tree, (9, 2)), (Draft::Unreadable, true));
        // The client offers names behind a typed `/` or `@`.
        let names = [
            RULE,
            "\x1b[0m/\x1b[7m \x1b[0m",
            RULE,
            "  model",
            "→ tree",
            FOOTER,
        ];
        assert_eq!(read(&names, (1, 1)), (Draft::Unreadable, true));
    }

    #[test]
    fn a_screen_without_a_box_is_unreadable_and_no_menu() {
        for rows in [
            &["", "", ""] as &[&str],
            &["→ alpha", "Done.", RULE, "words", RULE, FOOTER],
            &["────", EMPTY, "────"],
            &[RULE, EMPTY, "Done."],
            &["Done.", EMPTY, RULE],
            &["────────────", EMPTY, RULE],
        ] {
            assert_eq!(read(rows, (0, 1)), (Draft::Unreadable, false), "{rows:?}");
        }
        assert_eq!(read(&[RULE, EMPTY, RULE], (0, 9)).0, Draft::Unreadable);
    }

    /// The picture holds the newest rows then too.
    #[test]
    fn a_person_who_looks_at_older_rows_hides_nothing() {
        let list = [RULE, " → alpha", RULE, FOOTER];
        for (rows, draft, menu) in [
            (&list[..], Draft::Unreadable, true),
            (&[RULE, EMPTY, RULE], Draft::Empty, false),
        ] {
            let view = View {
                rows: rows.iter().map(|row| (*row).into()).collect(),
                cursor: (0, 1),
                scrolled: true,
            };
            let pi = find("pi").unwrap();
            assert_eq!(pi.shows_menu(&view), menu);
            assert_eq!(pi.draft(&view), draft);
        }
    }
}
