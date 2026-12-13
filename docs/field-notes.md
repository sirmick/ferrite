# Five listens in San Jose

On December 13, 2026 UTC, we used Ferrite’s AI panel API to operate an SDRplay RSPdx. The first question took three short listens on the discone. The second took two antennas and four completed FT8 slots. Below are the prompts and replies from the same Explorer session, recorded with Codex. Other assistants can repeat the listens through [MCP](02-protocol.md#client-setup). Times come from the tool log.

[FM](#three-fm-stations) · [FT8](#two-amateur-bands) · [Weather radio](#weather-radio) · [Survey files](#survey-files)

## Three FM stations

![Ferrite showing 106.5 MHz and the three RDS results](images/field/fm.png)

**Operator**

> Sweep 88.5, 92.3 and 106.5 MHz using listen for 12 seconds each, WBFM on Antenna A at 25 dB. Which stations can you identify from fresh RDS? Give a short table with PI codes and text. Leave the last station playing. No captures.

**Assistant**

> I’ll use only fresh RDS from each 12-second listen and leave 106.5 MHz playing. No captures.
>
> All three stations identified from fresh RDS during the 12-second listens.
>
> | MHz | Station | PI (hex) | RDS text |
> |---|---|---|---|
> | 88.5 | KQED | `3AAB` | NPR News |
> | 92.3 | KSJO | `A480` | Bolly 92.3 The Bay Area's Bollywood Station! |
> | 106.5 | KEZR | `1D2B` | MIX 1065 |
>
> 106.5 also showed tentative RadioText **“Neighborhood - Sweater Weather.”**
>
> **106.5 MHz is still playing**, WBFM on Antenna A at 25 dB. Receiver healthy. No captures made.

**Reading the evidence**
The calls to `listen` began at 01:35:23, 01:35:39 and 01:35:54 UTC. The receiver returned program identification codes 15019, 42112 and 7467 in decimal. Those match the three hex values above. The callsigns are the assistant's interpretations. The program service label on 88.5 changed during the window, with both “Newscast” and “NPR News” in the results.

## Two amateur bands

![Ferrite on 7.074 MHz with the completed comparison in the AI panel](images/field/ft8.png)

**Operator**

> Compare FT8 at 14.074 MHz on Antenna B (loop, 36 dB) and 7.074 MHz on Antenna C (longwire, 28 dB). Use listen with ft8-ft8 for 35 seconds each, in that order. Report only the two decode counts, the completed slots and which band was busier in these windows. No callsigns, captures or extra retunes. Leave 7.074 running.

**Assistant**

> I’ll count only fresh decodes and completed slots in the two requested windows.
>
> | Band | Decodes | Completed slots |
> |---|---:|---:|
> | 20 m (14.074 MHz) | 5 | 2 |
> | 40 m (7.074 MHz) | 8 | 2 |
>
> **40 m was busier** in these windows.

The loop listen started at 01:39:28 UTC and the longwire at 01:40:04. These are messages, so a station can appear more than once. Both the receiving antenna and gain changed. Repeat with the same antenna, gain and several alternating windows to compare bands more closely. The receiver kept running after the reply, so the screenshot's cumulative counter continued to grow.

## Weather radio

At 23:54 UTC on December 12, the discone picked up a weather broadcast on 162.400 MHz at 25 dB. Here is a short excerpt of Ferrite's offline speech recognition from that recording.

> For the rest of today, sunny highs in the 50s. North winds 5 to 10 miles per hour.

The streaming recognizer also picked up the wind speed. The excerpt lacks a forecast zone. A second listen at 162.525 MHz yielded no usable text in 16 seconds. See the [voice notebook](../analysis/san-jose-radio-2026-12-12.md) and [measurement CSV](../analysis/san-jose-radio-2026-12-12.csv).

## Repeat a listen

Start [Ferrite](../README.md#build-and-run) and select a radio. Check the active antenna and other listeners before retuning. Replace the frequency with a local broadcast in Hz. This request changes the live receiver.

```bash
curl -fsS http://127.0.0.1:12001/api/listen \
  -H 'Content-Type: application/json' \
  -d '{"freq_hz":88500000,"preset":"wbfm","secs":12}'
```

Look for fresh PI codes and text. If text is missing, check reception and try a longer window. For speech, select **Audio → Transcribe** on a voice preset. Keep the original wording and flag uncertain names or numbers.

## Survey files

In a separate [multi-mode survey](../analysis/san-jose-signals-2026-12-13/README.md), the loop received grid FF81 twice on 20 m. The approximate distance between grid centers was 10,326 km. Download the [interactive log](../analysis/san-jose-signals-2026-12-13/radio-log.html) and open it locally to explore the spots, ADS-B snapshot and APRS results.

![Reception summary from the earlier survey](../analysis/san-jose-signals-2026-12-13/reception.png)

**Weather fax replay**
The live 8.682 MHz attempt ran for 13 minutes without locking. The chart below came from an archived November 10 recording. Ferrite recovered 1,069 lines. The [fixture notes](../tests/modes/wefax/README.md) describe the shorter test recording.

![Point Reyes weather fax recovered from recorded IQ](../analysis/san-jose-signals-2026-12-13/point-reyes-replay.png)
