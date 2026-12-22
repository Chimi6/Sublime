# Text -> Markdown

**Latest** (2026-12-08, the text file read a piece at a time: text -> markdown 450.8 MB/s of input on the dense shape and 690.5 on prose, at 4.3 MB peak on both; every line PASSES)

## Purpose

Plain text read as paragraphs (runs of lines between blank lines) and
written as Markdown, with everything that would read as markup escaped.
It measures the text reader and the Markdown writer's escaping; the
same reader feeds `text -> html` and `text -> docx`.

## Reference

A stated goal (`pages-json.md`). Turning plain text into Markdown is close to
identity — paragraphs kept, blank lines preserved, nothing to escape in the
common case. `pandoc` can run it, but with no structure to recover the
comparison measures pandoc's fixed overhead, not the conversion, so a goal is
the more honest reference here. Implemented in `bench/src/pairs/text_markdown.rs`.

## Pass lines

Throughput >= 50 MB/s of input and peak memory <= 64 MB on the benchmark
inputs: the goals the document paths share (`pages-json.md`). No peer
turns text into Markdown.

## Method

**Machine.** Recorded with each results block from the harness's
machine line.

**Inputs.** Two shapes, 100,000 units each: `prose`, the `markdown-html`
generator's prose written to plain text by our own writer (56.1 MB of
long lines), and `dense`, the harness's own lines full of characters
Markdown would read as markup (`*`, `_`, `#`, `[`, `<`, backticks,
pipes, backslashes; 13.8 MB), which makes the writer escape the most.

**Statistics.** `bench/run.sh text-markdown`: three runs per command,
median wall clock of the whole process, peak resident memory from GNU
`time`, throughput in MB/s over the input file's bytes. Rows and units
follow `README.md`.

**Commands.** Per shape: `sublime -q convert prose.txt prose.md --to markdown`.

## Threats to validity

The reader is a line splitter; what the pair measures is the Markdown
writer's escaping, which the dense shape exercises harder than any real
text would.

## Results

### 2026-12-08, a text file read a piece at a time (`perf/text-and-harness`)

commit: this one (on 8336480)
machine: Linux 7.2.7-ogc1.1.fc44.x86_64 x86_64, 24 cpus, 13th Gen Intel(R) Core(TM) i7-13700K

| Target | Ours | Reference | Result |
|---|---|---|---|
| text -> markdown, dense (13.8 MB): throughput (MB/s of input) | 450.8 | goal: 50 | PASS |
| text -> markdown, dense: peak memory (MB) | 4.3 | goal: <= 64.0 | PASS |
| text -> markdown, prose (56.1 MB): throughput (MB/s of input) | 690.5 | goal: 50 | PASS |
| text -> markdown, prose: peak memory (MB) | 4.3 | goal: <= 64.0 | PASS |

The same harness on the commit before (8336480, the 1.1.3 integration
run earlier the same day) read 386.6 and 568.2 MB/s at 18.2 and 60.4 MB:
the prose memory line had 3.6 MB to spare, the thinnest of any pair, and
it was the input held whole. A text file (a rewindable input) is now
passed over twice, 256 KB at a time: once to see that it is UTF-8 to its
end with no ISO-2022-JP escape (the two things that would have it
decoded whole), noting a NUL on the way, and once to read its lines into
the writer. Nothing but one piece and the writer's 64 KB is held, so the
peak is the process's own 4 MB whatever the file's size; a line longer
than a piece grows the buffer to that line. A pipe, UTF-16, the Japanese
encodings, and bytes to refuse are read whole as before (a pipe of the
prose shape still peaks at 60.4 MB).

Alternated with the commit before, 21 rounds each, medians of the whole
process (other agents' builds were running, load average 5 to 6; the
order of the pairs was the same in every round):

| Conversion | Before | After | Peak before | Peak after |
|---|---|---|---|---|
| text -> markdown, prose | 80.2 ms | 56.6 ms | 60.2 MB | 4.5 MB |
| text -> markdown, dense | 28.3 ms | 24.2 ms | 17.8 MB | 4.6 MB |
| text -> html, prose | 55.0 ms | 37.8 ms | 60.4 MB | 4.5 MB |
| text -> html, dense | 18.7 ms | 16.7 ms | 18.1 MB | 4.9 MB |

The time saved is the 56 MB buffer never allocated and faulted in; the
second pass over the file costs less than that did. Output is
byte-identical to the commit before on 1,266 conversions: 211 inputs
(every text, Markdown, CSV, HTML, and JSON fixture read as text, the two
bench shapes, and 56 made for this change: a character, an
escape, a NUL, and a CRLF cut at each offset around it, byte-order
marks, UTF-16, Shift_JIS, EUC-JP, ISO-2022-JP, invalid bytes, one
2 MB line) to Markdown, HTML, Word, and JSON from a file and to Markdown
and HTML from a pipe, exit codes and messages included. `text -> docx`
and the other document outputs still read the text whole: their builder
keeps the text itself.

### 2026-10-21, the `v1-wrapup` branch, the 1.0.0 release run

commit: ec68950
machine: Darwin 24.5.0 arm64, 10 cpus, Apple M1 Max

| Target | Ours | Reference | Result |
|---|---|---|---|
| text -> markdown, dense (13.8 MB): throughput (MB/s of input) | 282.1 | goal: 50 | PASS |
| text -> markdown, dense: peak memory (MB) | 16.2 | goal: <= 64.0 | PASS |
| text -> markdown, prose (56.1 MB): throughput (MB/s of input) | 612.5 | goal: 50 | PASS |
| text -> markdown, prose: peak memory (MB) | 58.5 | goal: <= 64.0 | PASS |

The machine was in use during this run (load average 7 to 12 on 10
cores: a browser, a VPN client, a remote-desktop host), so the
wall-clock rows are noisier than they would be on an idle machine. This
block is from the M1 Max laptop and the previous one from the Linux
bench machine, so the rates are not a like-for-like comparison. Every
line still passes; prose memory is still the input held whole.

### 2026-09-24, first release of the text reader

commit: 34a9e90 (the reader's working tree, before its commit)
machine: Linux 7.1.5-ogc5.1.fc44.x86_64 x86_64, 24 cpus

| Target | Ours | Reference | Result |
|---|---|---|---|
| text -> markdown, dense (13.8 MB): throughput (MB/s of input) | 256.0 | goal: 50 | PASS |
| text -> markdown, dense: peak memory (MB) | 16.7 | goal: <= 64.0 | PASS |
| text -> markdown, prose (56.1 MB): throughput (MB/s of input) | 442.1 | goal: 50 | PASS |
| text -> markdown, prose: peak memory (MB) | 58.8 | goal: <= 64.0 | PASS |

## Conclusions

Five to nine times the goal. Memory on prose is the input held whole
(56 MB) since the writer borrows every line from it; a streaming
converter would read line by line, which nothing here needs yet.

2026-10-21, the 1.0.0 release run on the M1 Max laptop: 282.1 and
612.5 MB/s, five to twelve times the goal.

2026-12-08: nine to fourteen times the goal, and the memory lines pass
by a factor of fifteen: a text file to Markdown or HTML holds one piece
of it. What is left of the peak is the process itself.
