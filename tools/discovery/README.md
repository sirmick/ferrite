# Local discovery log

This is a receive-only worker for the RSPdx on devel. It requires Linux,
Python 3.10+ with SQLite and timezone data, `pgrep`, the SDRplay driver and a
[release build](../../README.md#build-and-run). It uses only Ferrite's HTTP
API for radio access. Each round owns a temporary loopback daemon, with
MQTT and radio restore off. It skips the round if another ferrited is
already present. The worker lock protects one history directory. A second
operator starting a radio in the middle of a round can still encounter
a busy device.

## Run and query

From the checkout on devel, one round takes roughly two minutes. For a
bounded session supply a future ISO timestamp with offset within 24 hours.

```sh
source soapysdr/env.sh
python3 tools/discovery/survey.py run
python3 tools/discovery/survey.py run --band 20m --no-ft8 --iq-mib 0
python3 tools/discovery/survey.py report --hours 12
python3 tools/discovery/survey.py report --hours 24 --band 20m --cell 14058000
```

For overnight use, set the end time explicitly and use a detached terminal.
Here the example calculates 07:00 tomorrow in San Jose.

```sh
until_time=$(TZ=America/Los_Angeles date -d 'tomorrow 07:00' --iso-8601=seconds)
tmux new-session -d -s ferrite-overnight -c "$PWD" \
  "source soapysdr/env.sh && exec python3 -u tools/discovery/survey.py run --interval 600 --until '$until_time'"
```

The worker starts a round every ten minutes by default and releases
the receiver between rounds. The deadline prevents another round from
starting. A round already in progress finishes. To stop after the
current round, create a file named `stop` in the history directory.
Move that file aside before starting a new session. A reboot ends the
worker. Keep devel running. No remote inference or external scheduler
is required.

## Coverage and limits

| Band | Span (MHz) | Antenna | Gain | Sample per round |
|---|---|---|---|---|
| 20 m | 14.000–14.100 | B, loop | 36 dB | 8 s |
| 40 m | 7.000–7.100 | C, longwire | 28 dB | 8 s |
| 80 m | 3.500–3.600 | C, longwire | 28 dB | 8 s |
| 10 m | 28.000–28.110 | C, longwire | 28 dB | 8 s |
| 2 m | 146.600–146.995 | A, discone | 35 dB | 4 s |
| 70 cm | 441.700–442.090 | A, discone | 35 dB | 4 s |

Every third full round starts with 35 seconds of FT8, on 20 m from
07:00 through 17:59 Pacific and 40 m otherwise. The worker saves
aggregate event and slot counts. VHF and UHF are power measurements
only. It does not follow voice traffic or collect transcripts.

Within an HF visit the worker chooses at most two peaks at least 12 dB
above the floor, favoring first sightings, keying and low prior counts.
It runs [inspect](../../docs/02-protocol.md#trying-cw-and-rtty-on-a-snapshot)
on the original snapshot. Candidate text is discarded. Ranked evidence
contains the preset, dial, character and word counts and evidence label.
Signal classifications and decoder rankings are hypotheses.

One new eligible HF cell per band per round can trigger a separate
six-second narrow IQ follow-up. The signal may already have gone.
Only that later recording can be replayed. The JSON sidecar identifies
the actual sample rate, center and start. Set `--iq-mib 0` for no
retention, including removal of previously retained survey IQ in this
root. Otherwise the worker prunes after captures and rounds to a default
128 MiB of IQ plus sidecars. History and recordings expire after 30 days
on the next run. A 128-point profile remains for each visit.

## Read the evidence

By default `--root` is `$XDG_STATE_HOME/ferrite/discovery` or
`~/.local/state/ferrite/discovery`. Use a dedicated private directory.
`latest.json` is an atomic summary of this session. Check `updated_utc`
and the worker process before relying on status. `history.sqlite3` is
the durable store. `report` queries any retained interval ending now.
No HTTP endpoint publishes these files.

A cell is 250 Hz wide on HF or 12.5 kHz on VHF/UHF. A visit counts at
most once per cell. The visit fraction divides hits by successful visits
to that band, including quiet visits. It is not transmitter airtime.
No entry for an hour means no samples. Missing bursts, drift across cell
boundaries, local interference and the 200-peak cap can bias results.
The report lists up to 25 busiest cells and 25 observed for the first
time within the selected window and retained history. The first run
has no baseline. Use multiple rounds before drawing conclusions.

To remember confirmed interference, use an exact cell from the report.

```sh
python3 tools/discovery/survey.py ignore --cell 14058000 --note "example only"
python3 tools/discovery/survey.py unignore --cell 14058000
python3 -B -m unittest discover -s tools/discovery
```

Ignore rules suppress follow-ups and ranked listings. Observations remain
available for audit via SQLite or the explicit hourly query.

## Longer HF keyboard windows

The optional keyboard worker uses the same dedicated receiver context.
Run it separately from the six-band worker. It requires NumPy and SciPy.
It takes a 90-second recording every ten minutes and checks for a
pre-existing daemon before each round. The receiver runs on devel.
Set an explicit end time with UTC offset, within the next 24 hours.

```sh
source soapysdr/env.sh
python3 -Bu tools/discovery/keyboard.py --until "$until_time"
```

It borrows the 240 kS/s IQ tap before demodulation in the WBFM graph.
The recorded interval covers several amateur keyboard windows at once.
It stops the pipeline, extracts 8 kS/s stereo IQ and looks for a strong
31.25 Hz symbol clock with a carrier after squaring, alternating
170 Hz tone pairs or sustained multitone groups. It tries matching
presets on 32-second excerpts. A spectral match or returned text is
unverified. Short, weak or off-center transmissions can be missed.

The station uses longwire C at 35 dB. The local-time rotation is
40/80/40 m at night and 20/40/20/15 m from 07:00 to 18:00 Pacific.
The default output is the private `keyboard` subdirectory of the
discovery root. Each listen adds up to 11.6 MB of IQ plus metadata and
trial text in `windows.jsonl`. The temporary full span is discarded.
There is no automatic deletion of the saved slices. Budget up to
1.7 GB per 24 hours. A file named `stop` in the keyboard directory
prevents further rounds. This worker does not restart on reboot.

Run `python3 -B -m unittest discover -s tools/discovery` from the
checkout to exercise the detectors against reference signals, the
San Jose CQ when present, and a negative noise control.
