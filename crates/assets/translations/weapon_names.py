#!/usr/bin/env python3
"""Makes weapon_names.tsv: every weapon's item definition index, class, slot, kill icon and name.

The input is TF2's item schema and English strings, `tf/scripts/items/items_game.txt` and
`tf/resource/tf_english.txt`, as the game has them or as SteamDatabase's GameTracking-TF2
repository keeps them (https://github.com/SteamDatabase/GameTracking-TF2):

    python3 -I weapon_names.py items_game.txt tf_english.txt <source> > weapon_names.tsv

`<source>` names where the files came from, such as the repository's commit, for the table's
header. A weapon is an item in a weapon's slot (primary, secondary, melee, pda, pda2, building),
which takes in shields and boots, once its prefabs are applied, but the slot tokens. Its kill icon
is its `item_iconname`, the name of its kills in the kill feed and the game's events, or else its
`item_logname`, and empty for most, whose kills are named after their class. Only the standard
library is used.
"""

import sys

WEAPON_SLOTS = {"primary", "secondary", "melee", "pda", "pda2", "building"}


def tokens(text):
    """The strings and braces of KeyValues text, without comments and conditions like [$WIN32]"""
    i, n = 0, len(text)
    while i < n:
        c = text[i]
        if c.isspace():
            i += 1
        elif text.startswith("//", i):
            end = text.find("\n", i)
            i = n if end < 0 else end
        elif c in "{}":
            yield c
            i += 1
        elif c == '"':
            i += 1
            out = []
            while i < n and text[i] != '"':
                if text[i] == "\\" and i + 1 < n and text[i + 1] in '"\\':
                    out.append(text[i + 1])
                    i += 2
                else:
                    out.append(text[i])
                    i += 1
            i += 1
            yield "".join(out)
        else:
            start = i
            while i < n and not text[i].isspace() and text[i] not in '{}"':
                i += 1
            word = text[start:i]
            # A condition after a value or a key
            if not (word.startswith("[") and word.endswith("]")):
                yield word


def parse(text):
    """KeyValues as nested lists of (key, value) pairs, which may repeat keys"""
    stream = tokens(text)

    def block():
        pairs = []
        for key in stream:
            if key == "}":
                return pairs
            value = next(stream)
            pairs.append((key, block() if value == "{" else value))
        return pairs

    return block()


def get(pairs, key):
    """The last value of `key`, ignoring case, or None"""
    found = None
    for k, v in pairs:
        if k.lower() == key:
            found = v
    return found


def read(path):
    with open(path, "rb") as file:
        data = file.read()
    if data.startswith(b"\xff\xfe") or data.startswith(b"\xfe\xff"):
        return data.decode("utf-16")
    return data.decode("utf-8-sig")


def main():
    items_game, english, source = sys.argv[1:4]
    schema = get(parse(read(items_game)), "items_game")
    prefabs = {name.lower(): fields for name, fields in get(schema, "prefabs") or []}
    tokens_ = get(get(parse(read(english)), "lang"), "tokens")
    strings = {key.lower(): value for key, value in tokens_ if isinstance(value, str)}

    def resolved(fields, seen=()):
        """The item's fields of note, with its prefabs', which it overrides; prefabs nest"""
        merged = {}
        for name in (get(fields, "prefab") or "").split():
            if name.lower() in prefabs and name.lower() not in seen:
                merged.update(resolved(prefabs[name.lower()], seen + (name.lower(),)))
        for key, value in fields:
            if isinstance(value, str):
                merged[key.lower()] = value
        return merged

    rows = []
    for index, fields in get(schema, "items") or []:
        if not index.isdigit() or not isinstance(fields, list):
            continue
        item = resolved(fields)
        slot = item.get("item_slot", "").lower()
        if slot not in WEAPON_SLOTS:
            continue
        token = item.get("item_name", "")
        name = strings.get(token.removeprefix("#").lower())
        item_class = item.get("item_class", "")
        icon = item.get("item_iconname") or item.get("item_logname") or ""
        if name and item_class and item_class != "slot_token":
            rows.append((int(index), item_class, slot, icon, " ".join(name.split())))

    print(f"# Every weapon by item definition index, from TF2's item schema: {source}")
    print("# Made by weapon_names.py; index, class, slot, kill icon and English name, tab-separated")
    for index, item_class, slot, icon, name in sorted(rows):
        print(f"{index}\t{item_class}\t{slot}\t{icon}\t{name}")


if __name__ == "__main__":
    main()
