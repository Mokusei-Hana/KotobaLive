#!/usr/bin/env python3
"""
Build the bundled open-source Japanese-Chinese/English core dictionary
(`src-tauri/resources/builtin_dict.jsonl.gz`) for KotobaLive.

Data sources & licenses (both CC BY-SA 4.0):
1. JMdict Common subset via `scriptin/jmdict-simplified`
   - Upstream: Electronic Dictionary Research and Development Group (EDRDG) JMdict
   - License: Creative Commons Attribution-ShareAlike 4.0 International (CC BY-SA 4.0)
   - URL: https://github.com/scriptin/jmdict-simplified/releases
2. Wiktionary Japanese-Chinese Yomitan export (`kty-ja-zh`) via `yomidevs/wiktionary-to-yomitan`
   - Upstream: Wiktionary contributors (extracted via Kaikki.org)
   - License: Creative Commons Attribution-ShareAlike 4.0 International (CC BY-SA 4.0)
   - URL: https://github.com/yomidevs/wiktionary-to-yomitan

Usage:
    python scripts/build_builtin_dict.py \
        --jmdict path/to/jmdict-eng-common.json.zip \
        --kty path/to/kty-ja-zh.zip \
        --output src-tauri/resources/builtin_dict.jsonl.gz
"""

from __future__ import annotations

import argparse
import gzip
import json
import re
import zipfile
from pathlib import Path
from typing import Any

SKIP_DATA_CONTENTS = {"backlink", "attribution", "references", "details-entry-examples"}
EXTRA_LIVE_TERMS = [
    "推し",
    "推す",
    "配信",
    "チェキ",
    "アンコール",
    "尊い",
    "ガチ",
    "神回",
    "初見",
    "スパチャ",
    "ペンライト",
    "ライブ",
    "MC",
    "コール",
    "レス",
]
WHITESPACE_RE = re.compile(r"\s+")


def normalize_space(text: str) -> str:
    return WHITESPACE_RE.sub(" ", text).strip()


def extract_sc_inline(node: Any) -> str:
    """Recursively extract inline plain text from a Yomitan structured-content node."""
    if node is None:
        return ""
    if isinstance(node, str):
        return node
    if isinstance(node, list):
        return "".join(extract_sc_inline(child) for child in node)
    if not isinstance(node, dict):
        return ""

    tag = str(node.get("tag", "")).lower()
    data = node.get("data") or {}
    if isinstance(data, dict) and data.get("content") in SKIP_DATA_CONTENTS:
        return ""
    if tag in {"details", "rt", "rp", "img", "style", "script"}:
        return ""
    if tag == "br":
        return " "
    if node.get("type") == "text":
        return str(node.get("text", ""))
    if node.get("type") == "image":
        return ""
    if node.get("type") == "structured-content":
        return extract_sc_inline(node.get("content"))

    return extract_sc_inline(node.get("content"))


def extract_kty_glosses(glossary_items: list[Any]) -> list[str]:
    """Extract clean Chinese glosses from a kty-ja-zh Yomitan term glossary array."""
    glosses: list[str] = []

    def walk(node: Any) -> None:
        if node is None:
            return
        if isinstance(node, str):
            cleaned = normalize_space(node)
            if cleaned:
                glosses.append(cleaned)
            return
        if isinstance(node, list):
            # Ignore non-lemma redirect tuples like ["おし", ["alternative kanji"]]
            if len(node) == 2 and isinstance(node[0], str) and isinstance(node[1], list):
                return
            for child in node:
                walk(child)
            return
        if not isinstance(node, dict):
            return

        node_type = node.get("type")
        if node_type == "structured-content":
            walk(node.get("content"))
            return
        if node_type == "text":
            cleaned = normalize_space(str(node.get("text", "")))
            if cleaned:
                glosses.append(cleaned)
            return
        if node_type == "image":
            return

        tag = str(node.get("tag", "")).lower()
        data = node.get("data") or {}
        if isinstance(data, dict) and data.get("content") in SKIP_DATA_CONTENTS:
            return
        if tag in {"details", "style", "script", "img"}:
            return
        if tag == "li":
            text = normalize_space(extract_sc_inline(node.get("content")))
            if text:
                glosses.append(text)
            return

        walk(node.get("content"))

    for item in glossary_items:
        walk(item)

    deduped: list[str] = []
    seen: set[str] = set()
    for g in glosses:
        if not g or g == "Wiktionary" or len(g) > 180:
            continue
        if g not in seen:
            seen.add(g)
            deduped.append(g)
        if len(deduped) >= 5:
            break
    return deduped


def to_hiragana(text: str) -> str:
    """Normalize Katakana characters to Hiragana for reading matching."""
    out: list[str] = []
    for ch in text:
        code = ord(ch)
        if 0x30A1 <= code <= 0x30F6:
            out.append(chr(code - 0x60))
        elif ch == "ヽ":
            out.append("ゝ")
        elif ch == "ヾ":
            out.append("ゞ")
        else:
            out.append(ch)
    return "".join(out)


def is_kana_only(text: str) -> bool:
    if not text:
        return False
    for ch in text:
        code = ord(ch)
        if not (
            0x3041 <= code <= 0x309F
            or 0x30A0 <= code <= 0x30FF
            or ch in {"ー", "・"}
        ):
            return False
    return True


def kana_applies_to_kanji(kana_obj: dict[str, Any], kanji_text: str) -> bool:
    applies = kana_obj.get("appliesToKanji")
    if applies is None:
        return True
    if not applies:
        return False
    return "*" in applies or kanji_text in applies


def select_reading_for_kanji(
    kanji_text: str,
    kana_list: list[dict[str, Any]],
) -> str | None:
    matching = [k for k in kana_list if kana_applies_to_kanji(k, kanji_text)]
    if not matching:
        return None
    for k in matching:
        if k.get("common"):
            return str(k["text"])
    return str(matching[0]["text"])


KtyZhIndex = dict[str, dict[str, tuple[str, list[str]]]]


def load_kty_zh_map(kty_zip: Path) -> tuple[KtyZhIndex, str]:
    """Load expr -> {normalized_reading: (raw_reading, zh_glosses)} from kty-ja-zh.zip."""
    zh_index: KtyZhIndex = {}
    revision = "unknown"

    with zipfile.ZipFile(kty_zip, "r") as zf:
        if "index.json" in zf.namelist():
            idx = json.loads(zf.read("index.json").decode("utf-8"))
            revision = str(idx.get("revision", revision))

        term_banks = sorted(
            n for n in zf.namelist() if n.startswith("term_bank_") and n.endswith(".json")
        )
        for bank_name in term_banks:
            rows = json.loads(zf.read(bank_name).decode("utf-8"))
            for row in rows:
                if not isinstance(row, list) or len(row) < 6:
                    continue
                expr = str(row[0] or "").strip()
                reading = str(row[1] or "").strip()
                def_tags = str(row[2] or "").strip()
                if not expr or def_tags == "non-lemma":
                    continue
                glosses = extract_kty_glosses(row[5] if isinstance(row[5], list) else [])
                if not glosses:
                    continue

                if reading:
                    norm_reading = to_hiragana(reading)
                elif is_kana_only(expr):
                    norm_reading = to_hiragana(expr)
                else:
                    norm_reading = ""

                readings_map = zh_index.setdefault(expr, {})
                prev = readings_map.get(norm_reading)
                if prev is None:
                    readings_map[norm_reading] = (reading, glosses)
                else:
                    prev_reading, prev_glosses = prev
                    merged = list(prev_glosses)
                    for g in glosses:
                        if g not in merged and len(merged) < 5:
                            merged.append(g)
                    readings_map[norm_reading] = (prev_reading or reading, merged)

    return zh_index, revision


def lookup_kty_zh(zh_index: KtyZhIndex, expr: str, reading: str) -> list[str]:
    """Resolve Chinese glosses prioritizing exact (expr, reading) match, falling back to
    expression-only lookup strictly when the reading bucket is unambiguous."""
    readings_map = zh_index.get(expr)
    if not readings_map:
        return []

    target_norm = to_hiragana(reading) if reading else ""
    if target_norm and target_norm in readings_map:
        return readings_map[target_norm][1]

    if "" in readings_map and len(readings_map) == 1:
        return readings_map[""][1]

    if not target_norm and len(readings_map) == 1:
        return next(iter(readings_map.values()))[1]

    return []


def build_builtin_entries(
    jmdict_zip: Path,
    zh_index: KtyZhIndex,
) -> tuple[list[list[Any]], dict[str, Any]]:
    with zipfile.ZipFile(jmdict_zip, "r") as zf:
        json_name = next(n for n in zf.namelist() if n.endswith(".json"))
        jmdict = json.loads(zf.read(json_name).decode("utf-8"))

    words = jmdict.get("words", [])
    entries: list[list[Any]] = []
    seen_keys: set[tuple[int, str, str]] = set()
    zh_matched_words = 0

    for word in words:
        seq = int(word.get("id", 0) or 0)
        kanji_list = word.get("kanji", [])
        kana_list = word.get("kana", [])
        senses = word.get("sense", [])

        if not kana_list or not senses:
            continue

        # Collect concise English glosses and POS tags
        pos_tags: list[str] = []
        en_glosses: list[str] = []
        usually_kana = False

        for sense in senses:
            for p in sense.get("partOfSpeech", []):
                if p not in pos_tags and len(pos_tags) < 4:
                    pos_tags.append(p)
            if "uk" in sense.get("misc", []):
                usually_kana = True
            sense_texts = [
                normalize_space(str(g.get("text", "")))
                for g in sense.get("gloss", [])
                if g.get("text")
            ]
            if sense_texts:
                joined = "; ".join(dict.fromkeys(sense_texts))
                if joined and joined not in en_glosses:
                    en_glosses.append(joined)
            if len(en_glosses) >= 6:
                break

        if not en_glosses:
            continue

        common_kana_objs = [k for k in kana_list if k.get("common")]
        primary_reading = str(
            common_kana_objs[0]["text"] if common_kana_objs else kana_list[0]["text"]
        )
        common_kanji = [str(k["text"]) for k in kanji_list if k.get("common")]
        fallback_kanji = [str(k["text"]) for k in kanji_list[:1]]
        tag_str = " ".join(pos_tags)

        # Determine valid (expression, reading, score) variants honoring JMdict appliesToKanji
        variants: list[tuple[str, str, int]] = []
        if common_kanji:
            for idx, k_text in enumerate(common_kanji[:2]):
                matched_reading = select_reading_for_kanji(k_text, kana_list)
                if matched_reading:
                    score = 100 if (idx == 0 and not usually_kana) else 80
                    variants.append((k_text, matched_reading, score))
            if usually_kana:
                variants.append((primary_reading, primary_reading, 110))
        else:
            variants.append((primary_reading, primary_reading, 100))
            if fallback_kanji:
                matched_reading = select_reading_for_kanji(fallback_kanji[0], kana_list)
                if matched_reading:
                    variants.append((fallback_kanji[0], matched_reading, 65))

        for extra_kana_obj in common_kana_objs[1:2]:
            extra_kana = str(extra_kana_obj["text"])
            variants.append((extra_kana, extra_kana, 70))
            if common_kanji and kana_applies_to_kanji(extra_kana_obj, common_kanji[0]):
                variants.append((common_kanji[0], extra_kana, 75))

        if not variants:
            variants.append((primary_reading, primary_reading, 100))

        kana_by_text = {str(k["text"]): k for k in kana_list}
        word_matched_zh = False
        for expr, reading, score in variants:
            key = (seq, expr, reading)
            if key in seen_keys:
                continue
            seen_keys.add(key)

            zh_glosses = lookup_kty_zh(zh_index, expr, reading)
            if not zh_glosses and expr == reading:
                kana_obj = kana_by_text.get(reading)
                for k_text in common_kanji + fallback_kanji:
                    if kana_obj is None or kana_applies_to_kanji(kana_obj, k_text):
                        zh_glosses = lookup_kty_zh(zh_index, k_text, reading)
                        if zh_glosses:
                            break
            if not zh_glosses and (usually_kana or not common_kanji):
                zh_glosses = lookup_kty_zh(zh_index, reading, reading)

            if zh_glosses:
                word_matched_zh = True
                glosses = zh_glosses[:4] + [f"[EN] {g}" for g in en_glosses[:2]]
            else:
                glosses = en_glosses[:5]

            entries.append([expr, reading, tag_str, score, glosses, seq])

        if word_matched_zh:
            zh_matched_words += 1

    # Add curated live/daily Japanese terms from Wiktionary ja-zh if absent from JMdict common
    existing_exprs = {e[0] for e in entries}
    extra_seq = 9_900_000
    for term in EXTRA_LIVE_TERMS:
        if term in existing_exprs or term not in zh_index:
            continue
        for raw_reading, zh_glosses in zh_index[term].values():
            extra_seq += 1
            entries.append([term, raw_reading, "n", 95, zh_glosses[:4], extra_seq])

    meta = {
        "jmdict_version": jmdict.get("version", "unknown"),
        "jmdict_date": jmdict.get("dictDate", "unknown"),
        "source_words": len(words),
        "zh_matched_words": zh_matched_words,
        "total_entries": len(entries),
    }
    return entries, meta


def main() -> None:
    parser = argparse.ArgumentParser(description="Build KotobaLive bundled dictionary")
    parser.add_argument("--jmdict", type=Path, required=True, help="Path to jmdict-eng-common.json.zip")
    parser.add_argument("--kty", type=Path, required=True, help="Path to kty-ja-zh.zip")
    parser.add_argument(
        "--output",
        type=Path,
        default=Path("src-tauri/resources/builtin_dict.jsonl.gz"),
        help="Output .jsonl.gz path",
    )
    args = parser.parse_args()

    zh_map, kty_rev = load_kty_zh_map(args.kty)
    entries, meta = build_builtin_entries(args.jmdict, zh_map)
    meta["kty_revision"] = kty_rev

    args.output.parent.mkdir(parents=True, exist_ok=True)
    with gzip.open(args.output, "wt", encoding="utf-8", compresslevel=9) as gz:
        header = {
            "id": "builtin-kotoba-core",
            "title": "KotobaLive 内置基础词典 (JMdict + Wiktionary 日汉/日英)",
            "revision": f"jmdict-{meta['jmdict_date']}-kty-{kty_rev}",
            "license": "CC BY-SA 4.0 (EDRDG JMdict & Wiktionary/Kaikki)",
            "entry_count": len(entries),
        }
        gz.write(json.dumps(header, ensure_ascii=False, separators=(",", ":")) + "\n")
        for row in entries:
            gz.write(json.dumps(row, ensure_ascii=False, separators=(",", ":")) + "\n")

    size_kb = args.output.stat().st_size / 1024
    print(
        f"Built {args.output} ({size_kb:.1f} KB): "
        f"{meta['total_entries']} entries from {meta['source_words']} JMdict common words "
        f"(Chinese glosses matched: {meta['zh_matched_words']}, kty rev: {kty_rev})"
    )


if __name__ == "__main__":
    main()
