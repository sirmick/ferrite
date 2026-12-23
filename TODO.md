# Open checks

## CW keying disagreement

On a single 24 WPM recording, spectrum reported keying while envelope
reported none at 13–18 dB swing. Both use a threshold above 18 dB, but
[spectrum](analysis/src/spectrum.rs) integrates each peak over 20 ms
and [envelope](analysis/src/envelope.rs) averages slice power over
[10 ms by default](server/src/analysis.rs).

Feed both paths the same synthetic keyed carrier with noise. Compare
swing and duty at matched 20 ms windows and vary slice bandwidth to
isolate the difference before changing either threshold.

## Empty fixture selection can pass

A misspelled `FERRITE_FIXTURES` entry can give a green replay check.
The [test](server/src/decode_api.rs) filters by directory and asserts
only that the mismatch list is empty. Check with
`FERRITE_FIXTURES=nonexistent ./scripts/ci-local.sh fixtures` and
inspect the empty `replayed:` line in `.run/ci-fixtures.log`. Distinguish
unknown explicit names from intentional skips on machines without LFS.
