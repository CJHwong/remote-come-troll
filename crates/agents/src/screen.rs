//! The visible characters of a pane, each with the two styles that tell a hint from text.
use rc_troll_core::l1_entities::input_box::View;

/// The cursor column of an empty input box, behind the mark of the client and one space.
/// The cursor counts columns, and a wide character takes two of them. Both characters
/// before this column are narrow, so here the column is also the place in the row.
pub(crate) const FIRST: usize = 2;
const BORDER: usize = 10;

#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct Style {
    shaded: bool,
    dim: bool,
    inverse: bool,
}
impl Style {
    /// Take the numbers of one color code. A number such as `4:3` or `58:2::1:2:3` holds
    /// its arguments itself, and the others end at the next semicolon.
    fn apply(&mut self, numbers: &str) {
        let mut numbers = numbers.split(';');
        while let Some(number) = numbers.next() {
            match number {
                "" | "0" => *self = Self::default(),
                "2" => self.dim = true,
                "22" => self.dim = false,
                "7" => self.inverse = true,
                "27" => self.inverse = false,
                "48" => {
                    self.shaded = true;
                    skip_color(&mut numbers);
                }
                "40" | "41" | "42" | "43" | "44" | "45" | "46" | "47" => self.shaded = true,
                "49" => self.shaded = false,
                "38" | "58" => skip_color(&mut numbers),
                _ => (),
            }
        }
    }
}
/// The arguments of a color can be 2 or 7, so they must not count as a style.
fn skip_color<'a>(numbers: &mut impl Iterator<Item = &'a str>) {
    let more = match numbers.next() {
        Some("5") => 1,
        Some("2") => 3,
        _ => 0,
    };
    numbers.take(more).for_each(drop);
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct Cell {
    shaded: bool,
    pub letter: char,
    pub dim: bool,
    pub inverse: bool,
}
impl Cell {
    pub fn is_blank(&self) -> bool {
        self.letter.is_whitespace()
    }
}

/// Split the text behind an escape character into its style numbers, if it has any, and the
/// text after the code. A link ends with a bell or with an escape and a backslash.
fn code(text: &str) -> (Option<&str>, &str) {
    if let Some(body) = text.strip_prefix('[') {
        let end = body.find(|c: char| ('@'..='~').contains(&c));
        let Some(end) = end else { return (None, "") };
        let (numbers, rest) = body.split_at(end);
        return (rest.starts_with('m').then_some(numbers), &rest[1..]);
    }
    if text.starts_with(']') {
        let Some(end) = text.find(['\x07', '\x1b']) else {
            return (None, "");
        };
        let rest = &text[end..];
        return (None, rest.strip_prefix("\x1b\\").unwrap_or(&rest[1..]));
    }
    let mut rest = text.chars();
    rest.next();
    (None, rest.as_str())
}
/// The visible characters of one row. `style` is what the row before it left on, because
/// tmux writes a code only where the style changes, also from one row to the next.
fn cells(row: &str, style: &mut Style) -> Vec<Cell> {
    let mut found = Vec::new();
    let mut rest = row;
    while let Some(letter) = rest.chars().next() {
        rest = &rest[letter.len_utf8()..];
        if letter == '\x1b' {
            let (numbers, after) = code(rest);
            rest = after;
            if let Some(numbers) = numbers {
                style.apply(numbers);
            }
        } else if !letter.is_control() {
            let Style {
                dim,
                inverse,
                shaded,
            } = *style;
            found.push(Cell {
                shaded,
                letter,
                dim,
                inverse,
            });
        }
    }
    found
}

/// The picture of a pane that shows what its client draws now.
pub(crate) struct Screen {
    rows: Vec<Vec<Cell>>,
    cursor: (usize, usize),
}
impl Screen {
    pub fn of(view: &View) -> Self {
        let mut style = Style::default();
        let rows = view.rows.iter().map(|row| cells(row, &mut style));
        Self {
            rows: rows.collect(),
            cursor: view.cursor,
        }
    }
    pub fn rows(&self) -> &[Vec<Cell>] {
        &self.rows
    }
    /// The column and the row.
    pub fn cursor(&self) -> (usize, usize) {
        self.cursor
    }
    /// The row of the cursor. It is empty when the cursor stands outside of the picture.
    pub fn cursor_row(&self) -> &[Cell] {
        self.rows.get(self.cursor.1).map_or(&[], Vec::as_slice)
    }
    fn is_border(&self, row: usize) -> bool {
        self.rows.get(row).is_some_and(|cells| {
            cells.len() >= BORDER && cells[..BORDER].iter().all(|cell| cell.letter == '─')
        })
    }
    /// The row of the cursor behind the mark of the client, if the row is an input box of
    /// one line. The first of these cells is in the column `FIRST`.
    pub fn input_box(&self, mark: [char; FIRST]) -> Option<&[Cell]> {
        let row = self.cursor.1;
        if !self.is_border(row.checked_sub(1)?) || !self.is_border(row + 1) {
            return None;
        }
        let (start, rest) = self.rows.get(row)?.split_at_checked(FIRST)?;
        start
            .iter()
            .map(|cell| cell.letter)
            .eq(mark)
            .then_some(rest)
    }
    /// Some Codex themes replace the rules with full rows of background color.
    /// The caller still checks the exact dim hint, cursor and status line.
    pub fn shaded_codex_box(&self) -> Option<&[Cell]> {
        let y = self.cursor.1;
        let line = self.rows.get(y)?;
        let margin = |row: &Vec<Cell>| {
            row.len() == line.len() && row.iter().all(|c| c.letter == ' ' && c.shaded)
        };
        if line.len() < BORDER
            || !margin(self.rows.get(y.checked_sub(1)?)?)
            || !margin(self.rows.get(y + 1)?)
        {
            return None;
        }
        let (mark, text) = line.split_at(FIRST);
        (letters(mark) == "› " && text.iter().all(|c| c.shaded)).then_some(text)
    }

    /// The cursor stands in an input box of any height.
    pub fn is_in_a_box(&self) -> bool {
        let row = self.cursor.1;
        let has_border = |mut rows: std::ops::Range<usize>| rows.any(|row| self.is_border(row));
        has_border(0..row) && has_border(row + 1..self.rows.len())
    }
    /// The cursor stands before the first character of the box.
    pub fn is_at_start(&self) -> bool {
        self.cursor.0 == FIRST
    }
    /// The letters of the row that is `down` rows below the cursor.
    pub fn below(&self, down: usize) -> String {
        self.rows
            .get(self.cursor.1 + down)
            .map_or_else(String::new, |row| letters(row))
    }
    /// The client draws a border in the last row of the pane, so it has no row left for more.
    pub fn ends_with_a_border(&self) -> bool {
        self.rows
            .len()
            .checked_sub(1)
            .is_some_and(|last| self.is_border(last))
    }
    /// The rows under the lowest border, from the last `count` rows with text. The words of
    /// the conversation are above it.
    pub fn footer(&self, count: usize) -> Vec<String> {
        let rows = (0..self.rows.len()).rev();
        rows.map(|row| (self.is_border(row), letters(&self.rows[row])))
            .skip_while(|(_, text)| text.trim().is_empty())
            .take(count)
            .take_while(|(border, _)| !border)
            .map(|(_, text)| text)
            .collect()
    }
    /// The first row with text under the lowest border.
    pub fn below_the_border(&self) -> String {
        let border = (0..self.rows.len()).rfind(|row| self.is_border(*row));
        let rows = border.map_or(&[][..], |border| &self.rows[border + 1..]);
        let mut texts = rows.iter().map(|row| letters(row));
        texts
            .find(|text| !text.trim().is_empty())
            .unwrap_or_default()
    }
}
pub(crate) fn letters(cells: &[Cell]) -> String {
    cells.iter().map(|cell| cell.letter).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The letters, then one mark for each: `d` dim, `i` inverse, `b` both, `.` none.
    fn shown(rows: &[&str]) -> Vec<(String, String)> {
        let mut style = Style::default();
        let mark = |cell: &Cell| match (cell.dim, cell.inverse) {
            (true, true) => 'b',
            (true, false) => 'd',
            (false, true) => 'i',
            (false, false) => '.',
        };
        rows.iter()
            .map(|row| {
                let cells = cells(row, &mut style);
                (letters(&cells), cells.iter().map(mark).collect())
            })
            .collect()
    }
    fn one(row: &str) -> (String, String) {
        shown(&[row]).remove(0)
    }
    fn pair(letters: &str, marks: &str) -> (String, String) {
        (letters.into(), marks.into())
    }

    #[test]
    fn a_style_lasts_until_its_end() {
        assert_eq!(
            one("a\x1b[2mb\x1b[7mc\x1b[22md\x1b[27me\x1b[2;7mf\x1b[mg\x1b[2mh\x1b[0mi"),
            pair("abcdefghi", ".dbi.b.d.")
        );
        // A reset and a new style in one code, as Claude Code writes its hint.
        assert_eq!(one("\x1b[7m\x1b[39mP\x1b[0;2mress"), pair("Press", "idddd"));
    }

    #[test]
    fn a_color_is_not_a_style() {
        for color in [
            "38;5;2",
            "48;5;7",
            "38;2;2;7;2",
            "48;2;7;7;7",
            "58;5;7",
            "58:2::2:7:2",
            "4:2",
            "1",
        ] {
            assert_eq!(one(&format!("\x1b[{color}ma")), pair("a", "."), "{color}");
            assert_eq!(one(&format!("\x1b[{color};2ma")), pair("a", "d"), "{color}");
        }
    }

    #[test]
    fn a_style_goes_on_in_the_next_row() {
        assert_eq!(
            shown(&["\x1b[2mone", "two\x1b[0m", "three"]),
            [
                pair("one", "ddd"),
                pair("two", "ddd"),
                pair("three", ".....")
            ]
        );
    }

    #[test]
    fn only_visible_characters_count() {
        let link = "\x1b]8;id=1;https://example.com/2m\x1b\\here\x1b]8;;\x07 now";
        assert_eq!(one(link), pair("here now", "........"));
        assert_eq!(one("\x0ea\x0f\x1b(b\x1b[2Kc"), pair("abc", "..."));
        assert_eq!(one("字\x1b[2m😀"), pair("字😀", ".d"));
        // A row that ends inside a code.
        for cut in ["a\x1b", "a\x1b[", "a\x1b[2", "a\x1b]8;;x", "a\x1b]8;;x\x1b"] {
            assert_eq!(one(cut).0, "a", "{cut:?}");
        }
    }
}
