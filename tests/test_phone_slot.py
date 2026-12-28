"""The server page and the phone app share one footer slot contract.

The page ships an empty #phone-connection-slot inside the sidebar footer. The
phone app fills that slot with its connection button after the page loads. A
browser leaves the slot empty. This test parses the served page as a DOM and
checks that the slot is unique, empty, and in the expected footer.
"""

from html.parser import HTMLParser
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
PAGE = ROOT / "crates/server/web/page.html"
PHONE = ROOT / "apps/phone/lib/browser_page.dart"

VOID = {
    "area",
    "base",
    "br",
    "col",
    "embed",
    "hr",
    "img",
    "input",
    "link",
    "meta",
    "param",
    "source",
    "track",
    "wbr",
}


class PageParser(HTMLParser):
    def __init__(self):
        super().__init__(convert_charrefs=True)
        self.stack = []
        self.comment = ""
        self.slots = []
        self.ids = []
        self.empty = False
        self.pending = False

    def handle_comment(self, data):
        self.comment = data.strip()

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if self.pending:
            self.empty = False
        if "id" in attrs:
            self.ids.append(attrs["id"])
        if tag == "span" and attrs.get("id") == "phone-connection-slot":
            self.slots.append(
                {
                    "parents": list(self.stack),
                    "comment": self.comment,
                }
            )
            self.pending = True
            self.empty = True
        if tag not in VOID:
            self.stack.append((tag, attrs))

    def handle_startendtag(self, tag, attrs):
        self.handle_starttag(tag, attrs)
        if tag not in VOID:
            self.handle_endtag(tag)

    def handle_data(self, data):
        if self.pending and data != "":
            self.empty = False

    def handle_endtag(self, tag):
        if self.pending and tag == "span":
            self.pending = False
        if self.stack and self.stack[-1][0] == tag:
            self.stack.pop()


class PhoneSlotContract(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.parser = PageParser()
        cls.parser.feed(PAGE.read_text(encoding="utf-8"))
        cls.phone = PHONE.read_text(encoding="utf-8")

    def test_the_page_ships_one_empty_slot(self):
        self.assertEqual(len(self.parser.slots), 1)
        self.assertTrue(self.parser.empty)
        self.assertNotIn("phone-connection", self.parser.ids)

    def test_the_slot_sits_in_the_sidebar_footer(self):
        parents = self.parser.slots[0]["parents"]
        self.assertEqual(parents[-1][0], "footer")
        self.assertIn("side-foot", parents[-1][1].get("class", "").split())
        self.assertLess(
            self.parser.ids.index("side-state"),
            self.parser.ids.index("phone-connection-slot"),
        )

    def test_the_slot_stays_at_the_far_right_of_the_footer(self):
        self.assertGreater(
            self.parser.ids.index("phone-connection-slot"),
            self.parser.ids.index("new-session-mobile-btn"),
        )

    def test_the_slot_has_a_comment_that_names_its_owner(self):
        comment = self.parser.slots[0]["comment"].lower()
        self.assertIn("phone", comment)
        self.assertIn("slot", comment)

    def test_the_phone_script_fills_the_footer_slot_and_opens_its_sheet(self):
        self.assertIn("getElementById('phone-connection-slot')", self.phone)
        self.assertIn("querySelector('.side-foot')", self.phone)
        self.assertNotIn("head-meta", self.phone)
        self.assertIn("window.PhoneBridge", self.phone)
        self.assertIn("postMessage('connection')", self.phone)
        self.assertIn("button.id = 'phone-connection'", self.phone)
        self.assertIn("button.className = 'icon-btn'", self.phone)
        self.assertNotIn("button.style.width = '30px'", self.phone)


if __name__ == "__main__":
    unittest.main()
