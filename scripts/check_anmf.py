#!/usr/bin/env python3
"""Independent ANMF checker for the M0 sewing spike.

Deliberately does NOT reuse the Rust parser: this re-derives chunk
structure with struct so payload-identity checks are a true
cross-validation of the sewer.

Modes:
  concat <sewn.webp> <seg1.webp> [seg2.webp ...]
      Assert sewn ANMF payloads == concatenation of segment payloads.
  stillsub <anim.webp> <still1.webp> [still2.webp ...]
      Assert each ANMF's sub-chunks match the corresponding still's
      ALPH?+VP8/VP8L chunks (fourcc + data, in order).
  patch-durations <file.webp> <fps>
      Rewrite ANMF durations in place using cumulative rounding.
"""
import struct
import sys


def chunks(data: bytes):
    """Yield (fourcc, payload, header_offset) for top-level chunks."""
    assert data[:4] == b"RIFF" and data[8:12] == b"WEBP", "not a WebP"
    pos = 12
    end = 8 + struct.unpack_from("<I", data, 4)[0]
    assert end == len(data), f"RIFF size mismatch: header says {end}, file {len(data)}"
    while pos < end:
        fourcc = data[pos : pos + 4]
        size = struct.unpack_from("<I", data, pos + 4)[0]
        yield fourcc, data[pos + 8 : pos + 8 + size], pos
        pos += 8 + size + (size & 1)
    assert pos == end, "chunk walk did not land on RIFF end"


def subchunks(anmf_data: bytes):
    pos = 16
    while pos < len(anmf_data):
        fourcc = anmf_data[pos : pos + 4]
        size = struct.unpack_from("<I", anmf_data, pos + 4)[0]
        yield fourcc, anmf_data[pos + 8 : pos + 8 + size]
        pos += 8 + size + (size & 1)


def anmfs(path):
    return [d for t, d, _ in chunks(open(path, "rb").read()) if t == b"ANMF"]


def mode_concat(argv):
    sewn, segs = argv[0], argv[1:]
    got = anmfs(sewn)
    want = [p for s in segs for p in anmfs(s)]
    if got != want:
        print(f"FAIL concat: {sewn} has {len(got)} ANMFs, segments give {len(want)}; "
              f"first mismatch at "
              f"{next((i for i,(a,b) in enumerate(zip(got,want)) if a!=b), 'length')}")
        return 1
    total_dur = sum(int.from_bytes(p[12:15], "little") for p in got)
    print(f"OK concat {sewn}: {len(got)} ANMF payloads identical to segments, "
          f"total duration {total_dur} ms")
    return 0


def mode_stillsub(argv):
    anim, stills = argv[0], argv[1:]
    got = anmfs(anim)
    if len(got) != len(stills):
        print(f"FAIL stillsub: {len(got)} frames vs {len(stills)} stills")
        return 1
    for i, (frame, still_path) in enumerate(zip(got, stills)):
        still_chunks = [(t, d) for t, d, _ in chunks(open(still_path, "rb").read())
                        if t in (b"ALPH", b"VP8 ", b"VP8L")]
        frame_subs = list(subchunks(frame))
        if frame_subs != still_chunks:
            print(f"FAIL stillsub frame {i}: ANMF subs "
                  f"{[(t.decode('latin1'), len(d)) for t,d in frame_subs]} != still "
                  f"{[(t.decode('latin1'), len(d)) for t,d in still_chunks]}")
            return 1
    print(f"OK stillsub {anim}: {len(got)} frames' sub-chunks match stills")
    return 0


def durations(count, fps):
    def at(i):
        return (2000 * i + fps) // (2 * fps)
    return [at(i + 1) - at(i) for i in range(count)]


def mode_patch_durations(argv):
    path, fps = argv[0], int(argv[1])
    data = bytearray(open(path, "rb").read())
    offsets = [off for t, _, off in chunks(bytes(data)) if t == b"ANMF"]
    durs = durations(len(offsets), fps)
    for off, d in zip(offsets, durs):
        # ANMF data starts at off+8; duration is bytes 12..15 of the frame header.
        data[off + 8 + 12 : off + 8 + 15] = d.to_bytes(3, "little")
    open(path, "wb").write(bytes(data))
    print(f"patched {len(offsets)} durations in {path} at {fps} fps "
          f"(total {sum(durs)} ms)")
    return 0


if __name__ == "__main__":
    if len(sys.argv) < 3:
        print(__doc__)
        sys.exit(2)
    mode, rest = sys.argv[1], sys.argv[2:]
    fn = {"concat": mode_concat, "stillsub": mode_stillsub,
          "patch-durations": mode_patch_durations}.get(mode)
    if fn is None:
        print(f"unknown mode {mode!r}")
        sys.exit(2)
    sys.exit(fn(rest))
