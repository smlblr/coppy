"""A small reader and writer for the subset of the gettext PO format that Coppy's catalogues use.

One quoted line per string, entries separated by a blank line, no wrapping: a one-word change then
shows as a one-line diff, and the output is deterministic.
"""

import re
from dataclasses import dataclass, field

_ESCAPES = {"\\": "\\\\", '"': '\\"', "\n": "\\n", "\t": "\\t", "\r": "\\r"}
_UNESCAPES = {"n": "\n", "t": "\t", "r": "\r", '"': '"', "\\": "\\"}


def quote(text):
    return '"' + "".join(_ESCAPES.get(c, c) for c in text) + '"'


def unquote(literal):
    body = literal.strip()
    assert body.startswith('"') and body.endswith('"'), literal
    out, i, body = [], 0, body[1:-1]
    while i < len(body):
        c = body[i]
        if c == "\\" and i + 1 < len(body):
            out.append(_UNESCAPES.get(body[i + 1], body[i + 1]))
            i += 2
        else:
            out.append(c)
            i += 1
    return "".join(out)


@dataclass
class Entry:
    msgid: str
    msgctxt: str | None = None
    msgid_plural: str | None = None
    msgstr: list = field(default_factory=lambda: [""])
    translator_comments: list = field(default_factory=list)  # lines after "# "
    references: list = field(default_factory=list)
    flags: list = field(default_factory=list)

    @property
    def key(self):
        return (self.msgctxt, self.msgid)

    @property
    def translated(self):
        return all(s != "" for s in self.msgstr)


def parse(text):
    """Returns (header_entry, entries); the header is the entry with the empty msgid."""
    entries = []
    for block in re.split(r"\n\s*\n", text.strip("\n")):
        entry = Entry(msgid="")
        current = None
        for line in block.split("\n"):
            if line.startswith("#: "):
                entry.references.extend(line[3:].split())
            elif line.startswith("#, "):
                entry.flags.extend(f.strip() for f in line[3:].split(","))
            elif line.startswith("# ") or line == "#":
                entry.translator_comments.append(line[2:])
            elif line.startswith("msgctxt "):
                current = "msgctxt"
                entry.msgctxt = unquote(line[8:])
            elif line.startswith("msgid_plural "):
                current = "msgid_plural"
                entry.msgid_plural = unquote(line[13:])
            elif line.startswith("msgid "):
                current = "msgid"
                entry.msgid = unquote(line[6:])
            elif line.startswith("msgstr["):
                index, rest = re.match(r"msgstr\[(\d+)\]\s+(.*)", line).groups()
                current = f"msgstr[{index}]"
                while len(entry.msgstr) <= int(index):
                    entry.msgstr.append("")
                entry.msgstr[int(index)] = unquote(rest)
            elif line.startswith("msgstr "):
                current = "msgstr[0]"
                entry.msgstr = [unquote(line[7:])]
            elif line.startswith('"'):
                piece = unquote(line)
                if current == "msgctxt":
                    entry.msgctxt += piece
                elif current == "msgid":
                    entry.msgid += piece
                elif current == "msgid_plural":
                    entry.msgid_plural += piece
                else:
                    index = int(re.match(r"msgstr\[(\d+)\]", current).group(1))
                    entry.msgstr[index] += piece
        entries.append(entry)
    header = next((e for e in entries if e.msgid == "" and e.msgctxt is None), None)
    return header, [e for e in entries if e is not header]


def header_fields(header):
    fields = {}
    for line in header.msgstr[0].split("\n"):
        if ": " in line:
            name, value = line.split(": ", 1)
            fields[name] = value
    return fields


def dump_entry(entry):
    lines = [f"# {c}" if c else "#" for c in entry.translator_comments]
    if entry.references:
        lines.append("#: " + " ".join(entry.references))
    if entry.flags:
        lines.append("#, " + ", ".join(entry.flags))
    if entry.msgctxt is not None:
        lines.append(f"msgctxt {quote(entry.msgctxt)}")
    lines.append(f"msgid {quote(entry.msgid)}")
    if entry.msgid_plural is not None:
        lines.append(f"msgid_plural {quote(entry.msgid_plural)}")
        for index, text in enumerate(entry.msgstr):
            lines.append(f"msgstr[{index}] {quote(text)}")
    else:
        lines.append(f"msgstr {quote(entry.msgstr[0])}")
    return "\n".join(lines)


def dump(header_lines, entries, leading_comments=()):
    """`header_lines` are the header's `Name: value` fields, one per line."""
    head = ["#" if not c else f"# {c}" for c in leading_comments]
    head += ['msgid ""', 'msgstr ""'] + [quote(f"{line}\n") for line in header_lines]
    parts = ["\n".join(head)] + [dump_entry(e) for e in entries]
    return "\n\n".join(parts) + "\n"
