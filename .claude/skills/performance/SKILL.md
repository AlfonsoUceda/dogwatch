---
name: performance
description: Measure dogwatch's CPU and memory on each screen with a large made-up history. Use after changing refreshing, drawing, the index, search or usage, or when asked if dogwatch is slow or heavy.
---

# Measure dogwatch's CPU and memory

Linux only, because it reads `/proc`. It needs python3 and about 1 GB of disk. Run from the root of the repository.

```
p=.claude/skills/performance/scripts
python3 $p/make_history.py /tmp/dogwatch-history
cargo build --release
python3 $p/measure.py /tmp/dogwatch-history target/release/dogwatch first-read
python3 $p/measure.py /tmp/dogwatch-history target/release/dogwatch list
```

The screens are `list`, `history`, `usage`, `projects`, `diff` and `search:WORD`. Flags: `--long` (one
conversation of 1,500 long answers), `--busy` (agents write all the time), `--away` (nobody has used
dogwatch for a minute) and `--256` (a terminal without 24-bit colour). One measurement takes about
25 seconds, or 95 with `--away`.

## Compare with the version before

Numbers from another machine only tell you the order of size, so measure both versions on yours:

```
git worktree add /tmp/dogwatch-before origin/main
(cd /tmp/dogwatch-before && cargo build --release)
python3 $p/measure.py /tmp/dogwatch-history /tmp/dogwatch-before/target/release/dogwatch list --long
git worktree remove --force /tmp/dogwatch-before
```

Each binary gets its own index. Measure at least the screen you changed, `list`, `list --long` and
`first-read`.

On 1 January 2027, commit f2461fc, with 4 cores of a 2.8 GHz Xeon, 244 sessions and 447 MB:

| Screen | CPU of one core | Memory |
| - | - | - |
| `list` | 1.9% | 12 MB |
| `list --256` | 2.2% | |
| `list --busy` | 2.2% | |
| `list --long` | 1.7% | 15 MB |
| `list --long --busy` | 2.0% | 18 MB |
| `history` | 0.7% | |
| `usage` | 0.7%, busy 3.5% | |
| `projects` | 0.6% | |
| `search:a`, the slowest kind | 1.0%, busy 7.3% | |
| `diff` of 24,000 lines | 2.0%, and 12% in `git` | 45 MB |
| `first-read` | 4.0 s | |

A second machine gave about half of these. Expect a point of noise. Look into anything that doubles on
the same machine, or a list above 5%. Before pull request 44, a long conversation took 20% and 282 MB.

## Traps

- A busy run changes the history, so an idle run next to it would look busy. `measure.py` waits for
  the other one. Run idle ones two at a time at most.
- "Its programs" is what `git` and `claude` use. In the diff, `git` outweighs dogwatch.
- The stand-in for `claude` costs almost nothing. The real `claude agents --json --all` took about 0.1 s
  of CPU, which is 5% of a core at one call every 2 seconds. So look at "lists agents" too.
- Something must read what dogwatch draws, or it stops and looks idle. `measure.py` does.

To find the cause, build with `CARGO_PROFILE_RELEASE_DEBUG=true CARGO_PROFILE_RELEASE_STRIP=false` and
use `valgrind --tool=callgrind` or `perf`. What helped so far: redo work only when the index changed, lay
out only the messages on screen, and draw only when something changed.

Delete `/tmp/dogwatch-history` when you are done.
