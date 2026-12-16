#!/usr/bin/env python3
"""Read, judge and write Pokéwalker save states (PWSTATE format version 1).

An independent implementation of docs/save-state.md, standard library only.

    pwstate.py check FILE [--firmware BIN]   judge the file; exit 0 if loadable
    pwstate.py show FILE                     decode every chunk as JSON
    pwstate.py rewrite FILE OUT              decode, re-encode, report byte equality
    pwstate.py strip FILE OUT TAG[,TAG...]   drop chunks, write a new SUM
    pwstate.py recover FILE EEPROM_OUT       write the 65,536-byte EEPROM array
"""

import argparse
import hashlib
import json
import os
import struct
import sys
import tempfile

MAGIC = b"PWSTATE\0"
VERSION = 1
SUM_TAG = b"SUM "
SECOND = 1 << 64  # times are in 2^-64 s


class Corrupt(Exception):
    pass


# ---------------------------------------------------------------- schema
#
# A type is one of:
#   ("u", n) / ("i", n)        little-endian integer of n bytes
#   ("raw", n)                 n bytes
#   ("rec", fields, post)      fields: [(name, type, check)], post(values) -> [problem]
#   ("arr", count, type)
# A check is None, ("flag",), ("range", lo, hi), ("set", values), ("mask", m).
# Range, flag and set violations make the file corrupt; bits outside a documented
# mask only warn, because the specification names the bits but states no range.

def u(n): return ("u", n)
def i(n): return ("i", n)
def raw(n): return ("raw", n)
def rec(*fields, post=None): return ("rec", list(fields), post)
def arr(n, t): return ("arr", n, t)

FLAG = ("flag",)
def rng(lo, hi): return ("range", lo, hi)
def one_of(*v): return ("set", v)
def mask(m): return ("mask", m)


def _later_post(v):
    if v["pending"] == 0 and v["time"] != 0:
        return ["no instant (0) but a nonzero time"]
    return []


def _opt_post(v):
    if v["present"] == 0 and v["offset"] != 0:
        return ["absent (0) but a nonzero offset"]
    return []


def _char_post(v):
    # Formats are judged only for a present character: an absent one may hold zeros.
    if v["present"] != 1:
        return []
    out = []
    for name, ok in (("data_bits", (5, 7, 8)), ("stop_bits", (1, 2)),
                     ("clocks_per_bit", (16, 32))):
        if v[name] not in ok:
            out.append(f"{name} {v[name]} not one of {ok}")
    for name in ("synchronous", "parity", "odd"):
        if v[name] not in (0, 1):
            out.append(f"{name} {v[name]} not 0 or 1")
    return out


LATER = rec(("pending", u(1), FLAG), ("time", u(16), None), post=_later_post)
EARLIER = u(16)
CLOCK_WAIT = rec(("clock", u(1), rng(0, 5)), ("divider", u(4), None),
                 ("state", u(1), rng(0, 2)), ("edges_or_time", u(16), None))
OPT_STEP = rec(("present", u(1), FLAG), ("offset", u(8), None), post=_opt_post)
CHARACTER = rec(("present", u(1), FLAG), ("synchronous", u(1), None),
                ("data_bits", u(1), None), ("parity", u(1), None), ("odd", u(1), None),
                ("stop_bits", u(1), None), ("clocks_per_bit", u(1), None),
                ("frame", u(2), None), post=_char_post)
XYZ = ("x", "y", "z")
OSC3 = ("main", "watch", "on_chip")

CHUNKS = {}


def chunk(tag, kind, t):
    CHUNKS[tag.encode()] = (kind, t)


chunk("INFO", "required", rec(("firmware_sha256", raw(32), None), ("hardware", u(1), None)))
chunk("FLSH", "conditional", rec(("flash", raw(49152), None)))
chunk("CPU ", "required", rec(
    *[(f"er{n}", u(4), None) for n in range(8)],
    ("pc", u(2), None), ("ccr", u(1), None), ("mode", u(1), rng(0, 5)),
    ("instructions_before_interrupt", u(1), rng(0, 1)),
    ("prefetch_held", u(1), FLAG), ("prefetch_address", u(2), None),
    ("prefetch_word", u(2), None)))
chunk("RAM ", "required", rec(("ram_f780", raw(2048), None)))
chunk("IO  ", "required", rec(("io_f000", raw(256), None), ("io_ff80", raw(128), None)))
chunk("HIDN", "required", rec(
    ("prescaler_s", u(2), rng(0, 8191)),
    ("prescaler_w", u(2), rng(0, 255)),
    ("rtc_subsecond", u(2), rng(0, 8191)),
    ("watchdog_osc_divider", u(2), rng(0, 2047)),
    ("aec_pwm_position", u(2), None),
    ("aec_pwm_output", u(1), rng(0, 1)),
    ("aec_pwm_duty", u(2), None),
    ("timer_b1_reload", u(1), None),
    ("timer_w_outputs", u(1), rng(0, 31)),
    ("latch_pdr1", u(1), None), ("latch_pdr3", u(1), None),
    ("latch_pdr8", u(1), None), ("latch_pdr9", u(1), None),
    ("ssu_sol_pending", u(1), rng(0, 1)),
    ("sci3_brc_cycles_left", u(2), rng(1, 256)),
    ("sci3_baud_level", u(1), rng(0, 1)),
    ("sci3_baud_half_cycles", u(1), None),
    ("pending_sssr", u(1), None), ("pending_ssr", u(1), None),
    ("pending_icsr", u(1), None), ("pending_tsrw", u(1), None),
    ("pending_eccsr", u(1), None), ("pending_tcsrwd2", u(1), None),
    ("comparators", u(1), rng(0, 63)),
    ("watch_clock_phase", u(1), rng(0, 3)),
    *[(f"osc_start_{o}", u(16), rng(0, 4 * SECOND)) for o in OSC3],
    ("main_cold_start", u(1), rng(0, 1))))
chunk("EEPR", "required", rec(
    ("array", raw(65536), None), ("status_nv", u(1), mask(0x8C)),
    ("write_enable_latch", u(1), FLAG)))
chunk("SENS", "required", rec(
    ("registers", raw(62), None), ("calibration", raw(19), None),
    ("sleeping", u(1), FLAG), ("new_data", u(1), FLAG),
    ("shadow", arr(3, rec(("msb_locked", u(1), FLAG), ("lsb", u(1), None),
                          ("msb", u(1), None))), None),
    ("low_g", u(1), mask(0x1F)), ("low_g_debounce", u(2), None),
    ("high_g", u(1), mask(0x1F)), ("high_g_debounce", u(2), None),
    ("any_motion_history", arr(3, rec(*[(a, i(2), None) for a in XYZ])), None),
    ("history_next_slot", u(1), rng(0, 2)),
    ("samples_since_restart", u(1), rng(0, 4)),
    ("filter_periods", u(1), None),
    ("any_motion_set_count", u(1), None), ("any_motion_clear_count", u(1), None),
    ("motion", u(1), mask(0x0F)),
    ("low_g_duration", u(1), None), ("high_g_duration", u(1), None)))
chunk("LCD ", "required", rec(
    ("display_ram", raw(4096), None), ("icon_ram", raw(256), None),
    ("page", u(1), None), ("column", u(2), None), ("start_line", u(1), None),
    ("icons_enabled", u(1), FLAG), ("display_on", u(1), FLAG),
    ("entire_display_on", u(1), FLAG), ("reverse", u(1), FLAG),
    ("segment_reverse", u(1), FLAG), ("common_reverse", u(1), FLAG),
    ("power_save", u(1), FLAG), ("contrast", u(1), rng(0, 63)),
    ("initial_com", u(1), None), ("duty", u(1), None), ("inversion_lines", u(1), None),
    ("regulator", u(1), None), ("power_control", u(1), None), ("booster", u(1), None),
    ("bias", u(1), None), ("gray_mode", u(1), None), ("palette", raw(8), None),
    ("temperature_slope", u(1), None), ("oscillator_control", u(1), None),
    ("oscillator_frequency", u(1), None), ("contrast_trim", u(1), None),
    ("otp_control", u(1), None), ("internal_oscillator_on", u(1), FLAG),
    ("read_modify_write", u(1), FLAG), ("rmw_saved_column", u(2), None)))
chunk("PINS", "required", rec(
    ("buttons", u(1), mask(0x07)), ("infrared", u(1), FLAG),
    *[(f"accel_{a}_ug", i(4), None) for a in XYZ],
    ("supply_mv", u(2), None), ("temperature_mdegc", i(4), None)))

chunk("EEPA", "conditional", rec(
    ("select", u(1), mask(0x03)), ("command", u(1), rng(0, 8)),
    ("address_phase", u(2), mask(0xFF03)), ("in_bits", u(1), None),
    ("in_count", u(1), rng(0, 7)), ("out_byte", u(1), None),
    ("out_bits_done", u(1), rng(0, 8)), ("q", u(1), rng(0, 2)),
    ("address", u(2), None), ("write_bytes_received", u(2), None),
    ("wrsr_received", u(1), FLAG), ("wrsr_byte", u(1), None),
    ("cycle", u(1), rng(0, 2)), ("cycle_address_or_status", u(2), None),
    ("cycle_start", EARLIER, None), ("cycle_end", LATER, None),
    ("page_latch", raw(128), None), ("page_written", arr(2, u(8)), None)))
chunk("SSUA", "conditional", rec(
    ("state", u(2), mask(0x7F)), ("out_byte", u(1), None), ("in_bits", u(1), None),
    ("clock_edges", u(1), rng(0, 16)), ("bits_out", u(1), rng(0, 8)),
    ("bits_sampled", u(1), rng(0, 8)), ("due", u(1), FLAG), ("when", CLOCK_WAIT, None)))
chunk("SCIA", "conditional", rec(
    ("tx_state", u(1), rng(0, 5)), ("tx_char", CHARACTER, None),
    ("tx_bit_cell", u(1), None), ("tx_next_step", OPT_STEP, None),
    ("receiving", u(1), FLAG), ("rx_format", CHARACTER, None),
    ("rx_data", u(1), None), ("rx_position", i(1), rng(-2, 127)),
    ("rx_parity", u(1), None), ("rx_errors", u(1), mask(0x18)),
    ("rx_next_sample", OPT_STEP, None),
    ("tdr_held", u(1), FLAG), ("tdr_byte", u(1), None),
    ("txd_level", u(1), FLAG), ("ir_pulse_lit", u(1), FLAG), ("rxd_level", u(1), FLAG),
    ("sck_in_level", u(1), FLAG), ("sck_out_level", u(1), FLAG),
    ("bit_start_offset", u(8), None), ("ir_next_pulse", OPT_STEP, None),
    ("pulse_end_kind", u(1), rng(0, 2)), ("pulse_end_offset", u(8), None),
    ("pulse_end_wait", CLOCK_WAIT, None), ("rx_pulse_end", OPT_STEP, None),
    ("sync_clock_step", OPT_STEP, None), ("pinmux_glitch_end", LATER, None)))


def _sena_post(v):
    detail = {1: 2, 2: 3, 3: 8, 4: 2}  # largest documented detail per I2C phase
    p, d = v["i2c_phase"], v["i2c_detail"]
    if p in detail and d > detail[p]:
        return [f"i2c_detail {d} out of range for phase {p}"]
    return []


chunk("SENA", "conditional", rec(
    ("csb_asserted", u(1), FLAG), ("spi_phase", u(1), rng(0, 2)),
    ("register_address", u(1), None), ("in_bits", u(1), None), ("in_count", u(1), None),
    ("three_wire_turnaround", u(1), FLAG),
    ("sdo_shifting", u(1), FLAG), ("sdo_byte", u(1), None), ("sdo_bits_done", u(1), None),
    ("sdo", u(1), rng(0, 2)), ("burst_pair", u(1), FLAG), ("pair_from_shadow", u(1), FLAG),
    ("pair_lsb", u(1), None), ("pair_msb", u(1), None), ("reserved14", u(1), rng(0, 0)),
    ("i2c_phase", u(1), rng(0, 4)), ("i2c_detail", u(1), None),
    ("i2c_ack_edge", u(1), rng(0, 2)), ("i2c_pointer", u(1), None),
    ("i2c_bits", u(1), None), ("i2c_shift", u(1), None), ("i2c_sda_low", u(1), FLAG),
    ("wake_up_complete", LATER, None), ("interface_ready", LATER, None),
    ("wake_up_pause_end", LATER, None), ("soft_reset_quiet_end", LATER, None),
    ("int_min_hold_end", LATER, None), ("calibration_copy_end", LATER, None),
    ("supply_fell", EARLIER, None), ("supply_low", u(1), FLAG),
    ("cold_start", u(1), FLAG), ("self_test_active", u(1), FLAG),
    ("self_test_phases_left", u(1), None), ("reserved144", u(1), rng(0, 0)),
    ("conversions_since_auto_wake", u(2), None),
    ("calibration_write_start", EARLIER, None), ("calibration_write_end", LATER, None),
    ("calibration_cell", u(1), None), ("calibration_value", u(1), None),
    post=_sena_post))
chunk("LCDA", "conditional", rec(
    ("in_bits", u(1), None), ("in_count", u(1), rng(0, 7)),
    ("awaiting_second", u(1), FLAG), ("first_byte", u(1), None),
    ("start_up_end", LATER, None)))


def _age_post(v):
    if v["age"] * 1000 > 16 * SECOND:
        return [f"age {v['age']} exceeds 16 ms"]
    return []


REFINEMENTS = {
    b"hosc": rec(*[(o, rec(("time", u(8), None), ("remainder", u(8), None)), None)
                   for o in OSC3]),
    b"hbma": rec(
        ("cycle_time", u(8), None), ("cycle_remainder", u(8), None),
        ("cycle_step", u(1), rng(0, 11)),
        ("front_end", arr(3, rec(("age", u(8), None), ("output", i(8), None),
                                 ("rate", i(8), None), post=_age_post)), None),
        ("filter", arr(3, rec(("next_slot", u(1), rng(0, 63)),
                              ("held", u(1), rng(0, 64)),
                              ("codes", arr(64, i(2)), None))), None)),
    b"hlcd": rec(
        ("running", u(1), FLAG), ("step_time", u(8), None), ("step_remainder", u(8), None),
        ("rate_numerator_hz", u(8), None), ("rate_denominator_hz", u(8), None),
        ("latched_duty", u(1), None), ("latched_icons_enabled", u(1), FLAG),
        ("latched_initial_com", u(1), None), ("latched_common_reverse", u(1), FLAG),
        ("latched_start_line", u(1), None), ("latched_frc_frames", u(1), None),
        ("pwm_steps_per_row", u(1), None), ("row", u(1), None), ("step", u(1), None),
        ("frc_frame", u(1), None), ("inversion_lines", u(1), None),
        ("lines_counted", u(1), None), ("inverted", u(1), FLAG),
        ("segment_latch", arr(2, u(8)), None)),
}
for _tag in REFINEMENTS:
    CHUNKS[_tag] = ("refinement", None)

chunk("wall", "ancillary", rec(("unix_ms", i(8), None), ("minutes_east", i(2), None)))
chunk("cond", "ancillary", rec(*[(f"{o}_hz", u(8), None) for o in OSC3],
                               ("battery_drop_mv", u(2), None)))
chunk("time", "ancillary", rec(("emulated_time", u(16), None)))

REQUIRED = [t for t, (k, _) in CHUNKS.items() if k == "required"]


# ---------------------------------------------------------------- codec

def size(t):
    k = t[0]
    if k in ("u", "i", "raw"):
        return t[1]
    if k == "rec":
        return sum(size(ft) for _, ft, _ in t[1])
    return t[1] * size(t[2])


def decode(t, b, off=0):
    k = t[0]
    if k in ("u", "i"):
        n = t[1]
        return int.from_bytes(b[off:off + n], "little", signed=(k == "i")), off + n
    if k == "raw":
        return bytes(b[off:off + t[1]]), off + t[1]
    if k == "rec":
        out = {}
        for name, ft, _ in t[1]:
            out[name], off = decode(ft, b, off)
        return out, off
    out = []
    for _ in range(t[1]):
        v, off = decode(t[2], b, off)
        out.append(v)
    return out, off


def encode(t, v):
    k = t[0]
    if k in ("u", "i"):
        return int(v).to_bytes(t[1], "little", signed=(k == "i"))
    if k == "raw":
        if len(v) != t[1]:
            raise ValueError("byte field has the wrong length")
        return bytes(v)
    if k == "rec":
        return b"".join(encode(ft, v[name]) for name, ft, _ in t[1])
    if len(v) != t[1]:
        raise ValueError("array has the wrong length")
    return b"".join(encode(t[2], x) for x in v)


def validate(t, v, path, errors, warnings, check=None):
    if check is not None:
        c = check[0]
        if c == "flag" and v not in (0, 1):
            errors.append(f"{path} = {v}, must be 0 or 1")
        elif c == "range" and not check[1] <= v <= check[2]:
            errors.append(f"{path} = {v}, outside {check[1]}–{check[2]}")
        elif c == "set" and v not in check[1]:
            errors.append(f"{path} = {v}, not one of {check[1]}")
        elif c == "mask" and v & ~check[1]:
            warnings.append(f"{path} = {v:#x} sets undocumented bits (documented {check[1]:#x})")
    if t[0] == "rec":
        for name, ft, fc in t[1]:
            validate(ft, v[name], f"{path}.{name}", errors, warnings, fc)
        if t[2]:
            errors.extend(f"{path}: {p}" for p in t[2](v))
    elif t[0] == "arr":
        for n, x in enumerate(v):
            validate(t[2], x, f"{path}[{n}]", errors, warnings)


def decode_chunk(tag, payload):
    """Return (value, errors, warnings). value is None when the chunk is unknown."""
    if tag not in CHUNKS:
        return None, [], []
    errors, warnings = [], []
    kind, t = CHUNKS[tag]
    if kind == "refinement":
        if len(payload) < 2:
            return None, [f"{tag.decode()} shorter than its revision"], []
        rev = int.from_bytes(payload[:2], "little")
        if rev != 1:
            return {"revision": rev, "unknown_body": payload[2:]}, [], []
        t = REFINEMENTS[tag]
        body = payload[2:]
        if len(body) < size(t):
            return None, [f"{tag.decode()} is {len(payload)} bytes, revision 1 needs {2 + size(t)}"], []
        v, end = decode(t, body)
        validate(t, v, tag.decode().strip(), errors, warnings)
        out = {"revision": 1, **v}
        if end < len(body):
            out["extra"] = body[end:]
        return out, errors, warnings
    if len(payload) < size(t):
        return None, [f"{tag.decode()!r} is {len(payload)} bytes, needs {size(t)}"], []
    v, end = decode(t, payload)
    validate(t, v, tag.decode().strip(), errors, warnings)
    if end < len(payload):
        v["extra"] = payload[end:]
    return v, errors, warnings


def encode_chunk(tag, v):
    kind, t = CHUNKS[tag]
    if kind == "refinement":
        head = v["revision"].to_bytes(2, "little")
        if v["revision"] != 1:
            return head + v["unknown_body"]
        t = REFINEMENTS[tag]
        body = encode(t, v)
    else:
        head, body = b"", encode(t, v)
    return head + body + v.get("extra", b"")


# ---------------------------------------------------------------- container

def kind_of(tag):
    if tag == SUM_TAG:
        return "sum"
    if tag in CHUNKS:
        return CHUNKS[tag][0]
    return "unknown"


def critical(tag):
    first = chr(tag[0])
    return not first.islower()


def parse_container(data):
    """Split a file into (version, flags, [(tag, payload)]). Raises Corrupt."""
    if len(data) < 12 or data[:8] != MAGIC:
        raise Corrupt("header: not a PWSTATE file")
    version, flags = struct.unpack_from("<HH", data, 8)
    chunks, seen, p = [], set(), 12
    while True:
        if p + 8 > len(data):
            raise Corrupt("SUM chunk missing" if p == len(data) else
                          f"chunk boundary: truncated chunk header at byte {p}")
        tag = data[p:p + 4]
        n = struct.unpack_from("<I", data, p + 4)[0]
        if not all(0x20 <= c < 0x7F for c in tag):
            raise Corrupt(f"chunk boundary: tag {tag!r} at byte {p} is not ASCII")
        if p + 8 + n > len(data):
            raise Corrupt(f"chunk boundary: {tag.decode()!r} at byte {p} runs past the end")
        if tag in seen:
            raise Corrupt(f"chunk {tag.decode()!r} appears twice")
        seen.add(tag)
        if tag == SUM_TAG:
            if n != 32:
                raise Corrupt(f"SUM chunk is {n} bytes, not 32")
            if hashlib.sha256(data[:p]).digest() != data[p + 8:p + 40]:
                raise Corrupt("checksum differs")
            if p + 40 != len(data):
                raise Corrupt(f"{len(data) - p - 40} bytes continue past SUM")
            return version, flags, chunks
        chunks.append((tag, data[p + 8:p + 8 + n]))
        p += 8 + n


def build(version, flags, chunks):
    body = MAGIC + struct.pack("<HH", version, flags)
    body += b"".join(t + struct.pack("<I", len(pl)) + pl for t, pl in chunks)
    return body + SUM_TAG + struct.pack("<I", 32) + hashlib.sha256(body).digest()


def write_atomic(path, data):
    d = os.path.dirname(os.path.abspath(path))
    fd, tmp = tempfile.mkstemp(dir=d, prefix=".pwstate-")
    try:
        with os.fdopen(fd, "wb") as f:
            f.write(data)
        os.replace(tmp, path)
    except BaseException:
        os.unlink(tmp)
        raise


def tag_arg(s):
    s = s.strip()
    if not 1 <= len(s) <= 4:
        sys.exit(f"bad tag {s!r}")
    return s.ljust(4).encode()


# ---------------------------------------------------------------- judging

def judge(data, firmware=None):
    """Return (outcome, reason, chunks, notes)."""
    notes = []
    try:
        version, flags, chunks = parse_container(data)
    except Corrupt as e:
        return "corrupt", str(e), None, notes
    if version != VERSION:
        return "unsupported", f"format version {version}", chunks, notes
    if flags != 0:
        return "unsupported", f"header flags {flags:#06x}", chunks, notes
    tags = {t: pl for t, pl in chunks}
    missing = [t.decode() for t in REQUIRED if t not in tags]
    if missing:
        return "corrupt", "required chunk missing: " + ", ".join(repr(m) for m in missing), chunks, notes

    info, errs, _ = decode_chunk(b"INFO", tags[b"INFO"])
    if errs:
        return "corrupt", errs[0], chunks, notes
    if info["hardware"] != 0:
        return "unsupported", f"describes other hardware ({info['hardware']})", chunks, notes

    errors, compat = [], []
    for tag, pl in chunks:
        if tag not in CHUNKS:
            continue
        v, e, w = decode_chunk(tag, pl)
        if CHUNKS[tag][0] == "ancillary" and v is None:
            notes.extend(f"skipped ancillary chunk: {x}" for x in e)
            continue
        errors.extend(e)
        notes.extend(w)
        if CHUNKS[tag][0] == "refinement" and v is not None and v["revision"] != 1:
            compat.append(f"{tag.decode()} revision {v['revision']} unknown")
    if errors:
        return "corrupt", "; ".join(errors), chunks, notes

    unknown = [t.decode() for t, _ in chunks if t not in CHUNKS and critical(t)]
    if unknown:
        return "unsupported", "unknown critical chunk " + ", ".join(repr(u) for u in unknown), chunks, notes

    want = info["firmware_sha256"]
    if b"FLSH" in tags:
        same = hashlib.sha256(tags[b"FLSH"][:49152]).digest() == want
        notes.append("FLSH matches INFO's firmware hash" if same else
                     "FLSH differs from INFO's firmware hash: the flash changed after loading")
    elif firmware is None:
        notes.append("no FLSH: loading needs the firmware whose SHA-256 is INFO's hash")
    if firmware is not None:
        if hashlib.sha256(firmware).digest() != want:
            return "unsupported", "the given firmware does not match INFO's hash", chunks, notes
        notes.append("the given firmware matches INFO's hash")

    for tag in REFINEMENTS:
        if tag not in tags:
            compat.append(f"{tag.decode()} absent")
    if compat:
        return "compatible", "; ".join(compat), chunks, notes
    return "exact", "", chunks, notes


def cmd_check(a):
    data = open(a.file, "rb").read()
    fw = open(a.firmware, "rb").read() if a.firmware else None
    outcome, reason, chunks, notes = judge(data, fw)
    print(outcome + (f": {reason}" if reason else ""))
    for tag, pl in chunks or []:
        k = kind_of(tag)
        if k == "unknown":
            k += " (critical)" if critical(tag) else " (ancillary, skipped)"
        print(f"  {tag.decode()!r:8} {len(pl):7}  {k}")
    if chunks is not None:
        print(f"  {'SUM '!r:8} {32:7}  sum")
    for n in notes:
        print(f"note: {n}")
    return 0 if outcome in ("exact", "compatible") else 1


# ---------------------------------------------------------------- show

def jsonable(v):
    if isinstance(v, (bytes, bytearray)):
        if len(v) <= 32:
            return v.hex()
        return {"length": len(v), "sha256": hashlib.sha256(v).hexdigest()}
    if isinstance(v, dict):
        return {k: jsonable(x) for k, x in v.items()}
    if isinstance(v, list):
        if v and all(isinstance(x, int) for x in v) and len(v) > 16:
            return " ".join(str(x) for x in v)
        return [jsonable(x) for x in v]
    return v


def cmd_show(a):
    data = open(a.file, "rb").read()
    try:
        version, flags, chunks = parse_container(data)
    except Corrupt as e:
        print(f"corrupt: {e}", file=sys.stderr)
        return 1
    out = {"version": version, "flags": flags, "chunks": []}
    for tag, pl in chunks:
        entry = {"tag": tag.decode(), "length": len(pl), "kind": kind_of(tag)}
        v, errs, warns = decode_chunk(tag, pl)
        if v is None:
            entry["payload"] = jsonable(pl)
        else:
            entry["fields"] = jsonable(v)
        if errs:
            entry["errors"] = errs
        if warns:
            entry["warnings"] = warns
        out["chunks"].append(entry)
    out["sum"] = data[-32:].hex()
    print(json.dumps(out, indent=1, ensure_ascii=False))
    return 0


# ---------------------------------------------------------------- write

def cmd_rewrite(a):
    data = open(a.file, "rb").read()
    try:
        version, flags, chunks = parse_container(data)
    except Corrupt as e:
        sys.exit(f"refusing: corrupt: {e}")
    if version != VERSION or flags != 0:
        sys.exit(f"refusing: version {version}, flags {flags:#x} unknown to this writer")
    out = []
    for tag, pl in chunks:
        if tag not in CHUNKS:
            if critical(tag):
                sys.exit(f"refusing: unknown critical chunk {tag.decode()!r}")
            out.append((tag, pl))
            continue
        v, errs, _ = decode_chunk(tag, pl)
        if v is None:
            sys.exit(f"refusing: {errs[0]}")
        for e in errs:
            print(f"warning: {e}", file=sys.stderr)
        out.append((tag, encode_chunk(tag, v)))
    result = build(version, flags, out)
    write_atomic(a.out, result)
    same = result == data
    print("identical: rewrite reproduced the input byte for byte" if same else
          f"different: {len(data)} bytes in, {len(result)} out")
    return 0 if same else 1


def cmd_strip(a):
    data = open(a.file, "rb").read()
    try:
        version, flags, chunks = parse_container(data)
    except Corrupt as e:
        sys.exit(f"refusing: corrupt: {e}")
    drop = {tag_arg(s) for s in a.tags.split(",") if s.strip()}
    if SUM_TAG in drop:
        sys.exit("refusing: SUM is rewritten, not stripped")
    present = {t for t, _ in chunks}
    for t in sorted(drop - present):
        print(f"note: {t.decode()!r} not present")
    for t in sorted(drop & present):
        if t in REQUIRED:
            print(f"warning: removing required chunk {t.decode()!r} makes the file corrupt")
    kept = [(t, pl) for t, pl in chunks if t not in drop]
    write_atomic(a.out, build(version, flags, kept))
    print(f"removed {len(chunks) - len(kept)} chunk(s), wrote {a.out}")
    return 0


def cmd_recover(a):
    data = open(a.file, "rb").read()
    try:
        version, flags, chunks = parse_container(data)
    except Corrupt as e:
        sys.exit(f"cannot recover: {e}")
    tags = dict(chunks)
    if b"EEPR" not in tags or len(tags[b"EEPR"]) < 65536:
        sys.exit("cannot recover: no complete EEPR chunk")
    outcome, reason, _, _ = judge(data)
    write_atomic(a.eeprom_out, tags[b"EEPR"][:65536])
    print(f"file judged {outcome}{': ' + reason if reason else ''}")
    print(f"wrote 65536-byte EEPROM array to {a.eeprom_out}")
    if b"FLSH" not in tags:
        print("note: no FLSH; starting the walker needs the firmware matching INFO")
    return 0


def main():
    p = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = p.add_subparsers(dest="cmd", required=True)
    c = sub.add_parser("check"); c.add_argument("file"); c.add_argument("--firmware")
    c.set_defaults(fn=cmd_check)
    c = sub.add_parser("show"); c.add_argument("file"); c.set_defaults(fn=cmd_show)
    c = sub.add_parser("rewrite"); c.add_argument("file"); c.add_argument("out")
    c.set_defaults(fn=cmd_rewrite)
    c = sub.add_parser("strip"); c.add_argument("file"); c.add_argument("out")
    c.add_argument("tags"); c.set_defaults(fn=cmd_strip)
    c = sub.add_parser("recover"); c.add_argument("file"); c.add_argument("eeprom_out")
    c.set_defaults(fn=cmd_recover)
    a = p.parse_args()
    sys.exit(a.fn(a))


if __name__ == "__main__":
    main()
