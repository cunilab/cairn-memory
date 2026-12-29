"""Word forms and shared words as chapters 6 and 8 of the 0.2.0 plan describe them.

PostgreSQL makes the word forms, in English and Indonesian. CAIRN_TEST_DATABASE_URL names a database
that may be used: nothing is stored in it.
"""
import collections
import json
import math
import os
import re
import subprocess
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
LANGUAGE = (ROOT / "crates/core/src/retrieve/language.rs").read_text()
# PostgreSQL has no Indonesian stop word list, so Cairn brings its own.
FUNCTION_WORDS = set(re.findall(r'"(\w+)"', LANGUAGE.split("FUNCTION_WORDS: &[&str] = &[")[1].split("];")[0]))
FORMS = """
select coalesce(json_agg(w order by o), '[]') from (
  select o, coalesce((
    select json_agg(json_build_array(e.l, i.l) order by e.p)
    from (select u.lexeme l, unnest(u.positions) p from unnest(to_tsvector('english', t)) u) e
    join (select u.lexeme l, unnest(u.positions) p from unnest(to_tsvector('indonesian', t)) u) i using (p)
  ), '[]'::json) w
  from json_array_elements_text($json$%s$json$::json) with ordinality x(t, o)) y"""


def word_forms(texts):
    """For each text its words in order, as (English stem, Indonesian stem). Function words are left out."""
    query = FORMS % json.dumps(list(texts)).replace("$json$", "")
    done = subprocess.run(["psql", os.environ["CAIRN_TEST_DATABASE_URL"], "-qAt", "-v", "ON_ERROR_STOP=1", "-f", "-"],
                          input=query, text=True, capture_output=True)
    if done.returncode:
        raise SystemExit(done.stderr)
    return [[tuple(w) for w in row if not FUNCTION_WORDS & set(w)] for row in json.loads(done.stdout)]


def once(words):
    """A word that comes twice, or in two forms, counts once."""
    seen, out = set(), []
    for english, indonesian in words:
        if english in seen or indonesian in seen:
            continue
        seen |= {english, indonesian}
        out.append((english, indonesian))
    return out


class Store:
    """Memories that one person can read: ids, texts, and which memory has which word."""

    def __init__(self, items, forms):
        self.ids = [i for i, _ in items]
        self.texts = [t for _, t in items]
        self.size = len(items)
        self.top = math.log(1 + self.size)      # the weight of a word that only one memory has
        self.has = collections.defaultdict(set)
        for n, words in enumerate(forms):
            for english, indonesian in words:
                self.has["e", english].add(n)
                self.has["i", indonesian].add(n)

    def having(self, word):
        return self.has["e", word[0]] | self.has["i", word[1]]

    def weight(self, word):
        """High for a rare word."""
        return math.log(1 + self.size / max(1, len(self.having(word))))
