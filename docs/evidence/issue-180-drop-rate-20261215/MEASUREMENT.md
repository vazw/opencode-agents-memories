# Issue 180 — profile-learning drop rate, 2026-12-01..2026-12-14

Status: **measurement only** — no production code change. Recorded 2026-12-15 for issue 180.

## Scope and method

- Window: 2026-12-01T00:00:00+07:00 .. 2026-12-14T23:59:59+07:00 (line timestamps).
- Source: `~/.opencode-mem/opencode-mem*.log*` (22 files, including `opencode-mem.log.old`), read-only
  grep/Python; the live directory was not touched.
- Reading rule (issue 180 §"What would settle it"): `profile.learning_items_dropped` events divided by
  `profile.learning_tick` events whose `completed` is non-zero.
- External-arm cost: issue 180 `## Candidate policies` lines 71–72 at `f357f84` (measured 2026-11-30);
  issue 179 line 108 records the same 154–220 s figure.
- Reproduce (read-only, writes nothing):

```sh
python3 - <<'EOF'
import glob, json, re
files = sorted(glob.glob('/home/opencode/.opencode-mem/opencode-mem*.log*'))
win = re.compile(r'^\[2026-12-(0[1-9]|1[0-4])T')
drops=[]; ticks=[]
for f in files:
    for line in open(f, errors='replace'):
        if not win.match(line): continue
        if 'profile.learning_items_dropped: ' in line:
            drops.append(json.loads(line.split('profile.learning_items_dropped: ',1)[1]))
        elif 'profile.learning_tick: ' in line:
            t=json.loads(line.split('profile.learning_tick: ',1)[1])
            if t['completed']>0: ticks.append(t)
a=[d for d in drops if d['accepted']==0]
b=[d for d in drops if len(d['dropped'])>d['accepted']]
print('drops',len(drops),'ticks',len(ticks),'rounds',sum(t['completed'] for t in ticks))
print('A',len(a),'B',len(b),'B_pct',round(100*len(b)/len(ticks),2))
print('accepted',sum(d['accepted'] for d in drops),'dropped',sum(len(d['dropped']) for d in drops))
EOF
```

Expected output:

```text
drops 19 ticks 83 rounds 85
A 0 B 5 B_pct 6.02
accepted 228 dropped 50
```

`opencode-mem.log.old` holds three clean 2026-12-04 completed ticks (15:25:08.455, 16:32:40.353,
17:14:04.326 +07:00, no drop events); a glob over `*.log` alone yields 80 tick events. Sum of
`completed` is 85 over the 83 tick events (81 events with 1, 2 events with 2).

## Measured counts

| Quantity | Value |
| --- | --- |
| `profile.learning_items_dropped` events | 19 |
| `profile.learning_tick` events with `completed > 0` | 83 (sum of `completed` = 85) |
| drop-carrying tick events | 19 / 83 = 22.89% |
| drop-carrying completed rounds (normalised) | 19 / 85 = 22.35% |
| accepted / dropped items across the 19 drop-carrying rounds | 228 accepted, 50 dropped (278 observed) |
| dropped share of items observed in those 19 rounds | 50 / 278 = 17.99% |

`profile.learning_tick` logs only `completed`, `due`, `failed` and carries no accepted-item count, so
the overall item-loss rate across all 83 tick events (including the 64 clean tick events) is unlogged.
17.99% applies only to the 19 drop-carrying rounds and must not be extrapolated onto every round.

Per-event `(accepted, dropped)` in chronological order:
`(8,9) (2,3) (6,7) (3,5) (9,1) (7,5) (2,3) (15,1) (7,5) (15,1) (18,1) (22,1) (29,1) (25,1) (13,1)
(17,1) (8,1) (8,1) (14,2)`.

Dropped items by rule:

| field | rule | count |
| --- | --- | --- |
| `preferences.evidence` | `not_array` | 22 |
| `workflows.description` | `too_long` | 11 |
| `preferences.confidence` | `out_of_range` | 8 |
| `patterns.description` | `too_long` | 4 |
| `workflows.steps` | `not_array` | 3 |
| `preferences.description` | `too_long` | 2 |

(sum 50)

## Candidate policies, priced (owner has not chosen)

| # | trigger | measured firing | cost |
| --- | --- | --- | --- |
| A | `accepted == 0 && !dropped.is_empty()` | 0 / 19 drop events; 0 / 83 tick events | one external call only on an all-dropped round; zero observed cost in the window |
| B | `dropped.len() > accepted` | 5 / 19 drop events; 5 / 83 tick events = 6.02% | one +154–220 s external call on those 5 ticks: +9.3–13.3 s mean per tick event (5 × 154 / 83 = 9.28; 5 × 220 / 83 = 13.25), or 5 / 85 = 5.88% of completed rounds, +9.1–12.9 s mean per completed round; 770–1100 s over the window; worst case within the 390 s bound accepted in issue 179 Q9 |
| C | none (keep the salve) | n/a | zero extra latency; 50 dropped items across the 19 drop-carrying rounds remain lost |

B's five trigger rows are `(8,9) (2,3) (6,7) (3,5) (2,3)`: 27 dropped and 21 accepted items on those
rounds; the other 14 drop-carrying rounds (23 dropped items) remain silent losses under B.

A fired 0 / 19 in this window: on the measured data it is observationally identical to C, and its
trigger is strictly inside B's (`accepted == 0` with non-empty drops implies `drops > accepted`).
B does not cost-dominate A (B adds +9.3–13.3 s mean per tick event). The record prices all three; it
does not choose one. B and C are for the owner to rule on.
