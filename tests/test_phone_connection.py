"""The server status message opens the native connection sheet on a phone.

The page owns one #side-state message in the sidebar footer. In the phone app,
the page makes it a button that sends "connection" through PhoneBridge. The app
does not inject another control into the footer.
"""

from html.parser import HTMLParser
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
PAGE = ROOT / "crates/server/web/page.html"
SCRIPT = ROOT / "crates/server/web/assets/app.js"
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
        self.ids = []
        self.status = []

    def handle_starttag(self, tag, attrs):
        attrs = dict(attrs)
        if "id" in attrs:
            self.ids.append(attrs["id"])
        if attrs.get("id") == "side-state":
            self.status.append({"parents": list(self.stack)})
        if tag not in VOID:
            self.stack.append((tag, attrs))

    def handle_startendtag(self, tag, attrs):
        self.handle_starttag(tag, attrs)
        if tag not in VOID:
            self.handle_endtag(tag)

    def handle_endtag(self, tag):
        if self.stack and self.stack[-1][0] == tag:
            self.stack.pop()


class PhoneConnectionContract(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.parser = PageParser()
        cls.parser.feed(PAGE.read_text(encoding="utf-8"))
        cls.script = SCRIPT.read_text(encoding="utf-8")
        cls.phone = PHONE.read_text(encoding="utf-8")

    def test_the_page_has_no_injected_connection_slot(self):
        self.assertNotIn("phone-connection-slot", self.parser.ids)
        self.assertNotIn("phone-connection", self.parser.ids)

    def test_the_status_message_sits_in_the_sidebar_footer(self):
        self.assertEqual(len(self.parser.status), 1)
        parents = self.parser.status[0]["parents"]
        self.assertEqual(parents[-1][0], "footer")
        self.assertIn("side-foot", parents[-1][1].get("class", "").split())

    def test_the_page_binds_the_status_message_to_the_connection_menu(self):
        self.assertIn('sayToPhone("connection")', self.script)
        self.assertIn('sideState.classList.add("phone-action")', self.script)
        self.assertIn('sideState.addEventListener("click"', self.script)

    def test_the_phone_script_does_not_inject_a_button(self):
        self.assertNotIn("button.id = 'phone-connection'", self.phone)
        self.assertNotIn("_connectionTrigger", self.phone)
        self.assertIn("window.rcTrollSeal", self.phone)
        self.assertIn("'PhoneBridge'", self.phone)


if __name__ == "__main__":
    unittest.main()
