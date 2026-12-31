"""Writes logic-pro-shape.aaf: a small AAF in the shape Logic Pro 10.7 exports (issue #2504).

Run with pyaaf2 installed:  python logic-pro-shape.py

What makes it Logic's shape, and not the shape of synthetic-two-tracks.aaf:
- the timecode slot is clocked in samples (edit rate 48000) while its Timecode says 24 fps;
- every slot and component uses the LegacySound / LegacyTimecode data definitions;
- every edit is a Mono Audio Gain OperationGroup around its SourceClip, with a VaryingValue
  Level parameter: no points on the first edit, a two-point envelope on the second, one level
  throughout on the third, and on the fourth a ramp written as Logic writes one, a step every
  192 samples, that ends above the source's level (issue #2508);
- a master mob's and a file source mob's slot is a Sequence: Filler(0), SourceClip, Filler(0);
- a stereo track is two mono slots, "name -L" and "name -R", over two mono WAV files;
- the file source mobs point at a tape source mob.

The WAV files are not written here: the test writes them (48 kHz, 16-bit, mono, 96000 frames).
"""

import struct
import aaf2
from aaf2.rational import AAFRational

RATE = 48000
FRAMES = 96000  # two seconds
MONO_GAIN = "9d2ea894-0968-11d3-8a38-0050040ef7d2"
LEVEL = "e4962321-2267-11d3-8a4c-0050040ef7d2"
LINEAR = "5b6c85a4-0ede-11d3-80a9-006008143e6f"
UNITY = 1 << 29  # Logic writes levels over 2^29


def wav_header(frames):
    data = frames * 2
    return (b"RIFF" + struct.pack("<I", 36 + data) + b"WAVE" + b"fmt " + struct.pack("<IHHIIHH", 16, 1, 1, RATE, RATE * 2, 2, 16)
            + b"data" + struct.pack("<I", data))


def padded(f, clip, kind):
    """Filler(0), clip, Filler(0), as Logic wraps the one clip of a master or file mob."""
    seq = f.create.Sequence(kind)
    seq.components.append(f.create.Filler(kind, 0))
    seq.components.append(clip)
    seq.components.append(f.create.Filler(kind, 0))
    seq.length = clip.length
    return seq


def main():
    with aaf2.open("logic-pro-shape.aaf", "w") as f:
        sound, timecode = "LegacySound", "LegacyTimecode"

        gain = f.create.OperationDef(MONO_GAIN, "")
        gain["IsTimeWarp"].value = False
        gain["Bypass"].value = 0
        gain["NumberInputs"].value = 1
        gain["OperationCategory"].value = "OperationCategory_Effect"
        gain.media_kind = sound
        f.dictionary.register_def(gain)
        level = f.create.ParameterDef(LEVEL, "", "", "Rational")
        f.dictionary.register_def(level)
        gain.parameters.append(level)
        linear = f.create.InterpolationDef(LINEAR, "", "")
        f.dictionary.register_def(linear)

        tape = f.create.SourceMob()
        tape.name = "Synthetic tape"
        tape.descriptor = f.create.TapeDescriptor()
        tape_slot = tape.create_empty_slot(edit_rate=RATE, media_kind=sound, slot_id=1)
        tape_slot.segment.length = FRAMES
        f.content.mobs.append(tape)

        masters = {}
        for side in ("L", "R"):
            name = "Synthetic door.%s.wav" % side
            file_mob = f.create.SourceMob()
            file_mob.name = name
            desc = f.create.WAVEDescriptor()
            desc["Summary"].value = bytearray(wav_header(FRAMES))
            desc["SampleRate"].value = RATE
            desc["Length"].value = FRAMES
            desc["ContainerFormat"].value = f.dictionary.lookup_containerdef("AAF")
            loc = f.create.NetworkLocator()
            loc["URLString"].value = "file:///Users/someone/Desktop/Audio%20Files/" + name.replace(" ", "%20")
            desc["Locator"].append(loc)
            file_mob.descriptor = desc
            to_tape = tape.create_source_clip(slot_id=1, start=0, length=FRAMES, media_kind=sound)
            slot = file_mob.create_timeline_slot(RATE, slot_id=1)
            slot.segment = padded(f, to_tape, sound)
            f.content.mobs.append(file_mob)

            master = f.create.MasterMob(name)
            to_file = file_mob.create_source_clip(slot_id=1, start=0, length=FRAMES, media_kind=sound)
            slot = master.create_timeline_slot(RATE, slot_id=1)
            slot.segment = padded(f, to_file, sound)
            f.content.mobs.append(master)
            masters[side] = master

        comp = f.create.CompositionMob("Synthetic Logic scene")
        f.content.mobs.append(comp)
        # (gap before the edit, start in the source, length, level points as (time, level) over the edit)
        half = UNITY // 2
        # 0 dB down to -24 dB over 9600 samples in 50 steps, held, then up to twice the source's level.
        ramp = [(192 * i, round(UNITY * 10 ** (-24 * i / 50 / 20))) for i in range(51)]
        ramp += [(192 * i, ramp[50][1]) for i in range(51, 100)] + [(19200, 2 * UNITY)]
        edits = [
            (24000, 12000, 36000, []),
            (6000, 48000, 24000, [(0, 3 * UNITY // 4), (24000, UNITY // 4)]),
            (6000, 0, 19200, [(0, half), (9600, half), (19200, half)]),
            (4800, 24000, 19200, ramp),
        ]
        for index, side in enumerate(("L", "R")):
            slot = comp.create_timeline_slot(RATE, slot_id=index + 1)
            slot.name = "Door -%s" % side
            seq = f.create.Sequence(sound)
            for gap, start, length, points in edits:
                seq.components.append(f.create.Filler(sound, gap))
                clip = masters[side].create_source_clip(slot_id=1, start=start, length=length, media_kind=sound)
                group = f.create.OperationGroup(gain, length, sound)
                group.segments.append(clip)
                envelope = f.create.VaryingValue()
                envelope.parameterdef = level
                envelope["Interpolation"].value = linear
                envelope["PointList"].value = []  # present and empty on an edit at one level
                for time, value in points:
                    point = f.create.ControlPoint()
                    point["Time"].value = AAFRational("%d/%d" % (time, length))
                    point["Value"].value = AAFRational("%d/%d" % (value, UNITY))
                    point["EditHint"].value = "Proportional"
                    envelope["PointList"].append(point)
                group.parameters.append(envelope)
                seq.components.append(group)
            seq.length = sum(gap + length for gap, _, length, _ in edits)
            slot.segment = seq

        tc_slot = comp.create_timeline_slot(RATE, slot_id=0)
        tc = f.create.Timecode(24, False)
        tc.media_kind = timecode
        tc.start = 0
        tc.length = 0
        tc_slot.segment = tc


if __name__ == "__main__":
    main()
