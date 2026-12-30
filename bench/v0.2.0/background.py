"""Weeks of ordinary notes, the same for every way that remembers: 120 for a project, 36 or 96 for a person.

With only one or two memories in the store, a notes file can't lose: everything it holds is shown at the
start. Real memories fill up. So each store starts with the same 150 or so true but unrelated notes.
They never touch the subject of a task. All names are made up.
"""
HARBOR_PARTS = "billing search stock loyalty refunds pricing kiosk fleet menu invoices audit catalog".split()
ATLAS_PARTS = "picker packer dock forklift scales returns pallets racks gates belts sensors shifts".split()
OWNERS = "Gilang Hana Indra Joko Kartika Lestari Made Nadia Oscar Putri Rizal Tari".split()
MONTHS = "January February March April May June July August September October November December".split()
TOOLS = "Redis SQLite RabbitMQ Caddy Meilisearch Grafana Playwright Terraform Vector Litestream Traefik Mailpit".split()
REASONS = ["it runs on one small machine", "two of us know it well", "the older one lost messages", "it needs no license", "backups are simple",
           "it starts in under a second", "the docs are good", "support answers within a day", "it speaks plain SQL", "we can host it in Jakarta",
           "it survived our load test", "it has a dry-run mode"]
COLUMNS = "created_at customer status sku branch paid_at shelf batch lane owner_id kind updated_at".split()
DAYS = "Monday Tuesday Wednesday Thursday Monday Tuesday Wednesday Thursday Monday Tuesday Wednesday Thursday".split()
PROJECT = [
    ("fact", "{P} port", "{P} listens on port {a} on the production machines."),
    ("fact", "{P} logs", "{P} keeps its logs for {b} days. Older ones go to the archive."),
    ("rule", "Who looks after {p}", "{owner} looks after {p}. Ask {owner} before you change its tables."),
    ("fact", "Failed {p} jobs", "A failed {p} job is parked in the table {p}_dead after {c} minutes."),
    ("decision", "{tool} for {p}", "We chose {tool} for {p}, because {reason}."),
    ("gotcha", "Slow {p} tests", "The {p} tests skip their slow part unless {U}_FULL=1 is set."),
    ("gotcha", "Missing index in {p}", "{P} was slow in {month} because {col} had no index. It has one now."),
    ("fact", "{P} dashboard", "The {p} dashboard is called {p}-{b} and shows the last {c} hours."),
    ("fact", "{P} feature flags", "{P} reads its feature flags again every {c} minutes."),
    ("decision", "{P} demo", "The {p} demo is every second {day}, and {owner} runs it."),
]
FRIENDS = "Tono Wulan Yoga Zahra Bagas Cahya Dimas Eka Fitri Galih Intan Laras".split()
CITIES = "Bandung Solo Medan Malang Padang Semarang Manado Ambon Bogor Kediri Palu Serang".split()
FOODS = "gudeg pempek bakso rawon martabak siomay klepon lumpia ketoprak pecel serabi asinan".split()
THINGS = ["drill", "tent", "blue umbrella", "chess set", "slow cooker", "bike pump", "projector", "ladder", "camera bag", "sewing box", "label maker", "guitar"]
SPOTS = ["hall closet", "garage", "top shelf", "car", "attic", "kitchen drawer", "office", "storage unit", "under the stairs", "balcony box", "desk", "guest room"]
PERSONAL = [
    ("fact", "{friend}'s birthday", "{friend}'s birthday is on {n} {month}."),
    ("fact", "{friend}'s favorite snack", "{friend} loves {food}."),
    ("fact", "Where {friend} lives", "{friend} moved to {city} in {month}."),
    ("fact", "The {thing}", "The {thing} is in the {spot}."),
    ("fact", "Lent the {thing}", "{friend} once borrowed the {thing} and gave it back in {month}."),
    ("fact", "{friend}'s pet", "{friend} has a cat that is {n} years old."),
    ("decision", "Gift for {friend}", "I decided to give {friend} a plant and not a voucher."),
    ("fact", "Shop in {city}", "The good secondhand shop in {city} closes at {n} in the evening on {day}s."),
]


def _fill(kind, title, text, i, part=""):
    words = {"p": part, "P": part.capitalize(), "U": part.upper(), "owner": OWNERS[(i * 5 + 3) % 12], "tool": TOOLS[i], "reason": REASONS[(i * 7) % 12],
             "month": MONTHS[(i * 5 + 1) % 12], "col": COLUMNS[(i * 5 + 2) % 12], "day": DAYS[i], "a": 7100 + i * 13, "b": 11 + i * 3, "c": 4 + i * 5,
             "friend": FRIENDS[i], "food": FOODS[i], "city": CITIES[i], "thing": THINGS[i], "spot": SPOTS[(i * 5) % 12], "n": 3 + i}
    return {"kind": kind, "title": title.format(**words), "text": text.format(**words)}


def project_notes(base):
    parts = {"harbor": HARBOR_PARTS, "atlas": ATLAS_PARTS}.get(base, [])
    return [_fill(*row, i, part) for row in PROJECT for i, part in enumerate(parts)]


def personal_notes(base):
    rows = PERSONAL if base == "desk" else PERSONAL[:3]
    return [_fill(*row, i) for row in rows for i in range(12)]
