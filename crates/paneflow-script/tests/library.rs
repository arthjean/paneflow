#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use crate::support;

use paneflow_script::{Level, Outcome};
use serde_json::json;
use support::{FakeBackend, failed, harness, harness_with, returned, run};

#[test]
fn text_is_measured_in_cells_and_not_in_bytes() {
    let value = returned(run("local t = paneflow.text \
         return { ascii = t.width('abc'), accent = t.width('été'), wide = t.width('日本'), \
                  combined = t.width('e\\u{301}'), control = t.width('a\\27\\tb'), \
                  empty = t.width('') }"));
    assert_eq!(
        value,
        json!({"ascii": 3, "accent": 3, "wide": 4, "combined": 1, "control": 2, "empty": 0})
    );
}

#[test]
fn text_wraps_at_spaces_and_breaks_only_a_word_wider_than_the_line() {
    let value = returned(run("local w = paneflow.text.wrap \
         return { words = w('the quick brown fox', 10), long = w('ab abcdefgh c', 4), \
                  lines = w('one\\n\\n  two', 8), wide = w('日本語', 4), empty = w('', 5) }"));
    assert_eq!(value["words"], json!(["the quick", "brown fox"]));
    assert_eq!(value["long"], json!(["ab", "abcd", "efgh", "c"]));
    assert_eq!(value["lines"], json!(["one", "", "  two"]));
    assert_eq!(value["wide"], json!(["日本", "語"]));
    assert_eq!(value["empty"], json!([""]));
}

#[test]
fn text_is_padded_and_truncated_to_a_width() {
    let value = returned(run("local t = paneflow.text \
         return { pad = t.pad('日', 4) .. '|', longer = t.pad('abcdef', 3), \
                  cut = t.truncate('abcdef', 4), fits = t.truncate('abcd', 4), none = t.truncate('abc', 0), \
                  wide = t.truncate('日本語', 4), left = t.truncate_left('/home/me/work', 6), \
                  left_fits = t.truncate_left('work', 4) }"));
    assert_eq!(
        value,
        json!({
            "pad": "日  |", "longer": "abcdef", "cut": "abc\u{2026}", "fits": "abcd", "none": "",
            "wide": "日\u{2026}", "left": "\u{2026}/work", "left_fits": "work"
        })
    );
}

#[test]
fn time_formats_and_parses_rfc_3339() {
    let value = returned(run("local t = paneflow.time \
         local bad, reason = t.parse('2026-01-31 09:30') \
         local day, day_reason = t.parse('2026-02-31T00:00:00Z') \
         return { zero = t.format(0), fraction = t.format(1.5), \
                  parsed = t.parse('1970-01-02T00:00:00+01:00'), \
                  half = t.parse('1970-01-01T00:00:00.5Z'), \
                  whole = math.type(t.parse('1970-01-01T00:00:01Z')), \
                  again = t.parse(t.format(1767225600)), \
                  bad = bad == nil and reason, day = day == nil and day_reason }"));
    assert_eq!(value["zero"], "1970-01-01T00:00:00Z");
    assert_eq!(value["fraction"], "1970-01-01T00:00:01.5Z");
    assert_eq!(value["parsed"], 82_800);
    assert_eq!(value["half"], 0.5);
    assert_eq!(value["whole"], "integer");
    assert_eq!(value["again"], 1_767_225_600);
    for refused in ["bad", "day"] {
        let reason = value[refused].as_str().unwrap();
        assert!(reason.contains("is not an RFC 3339 time"), "{reason}");
    }
}

#[test]
fn time_now_is_the_wall_clock_and_monotonic_follows_the_script_clock() {
    let before = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    let value = returned(run(
        "local start = paneflow.time.monotonic() paneflow.sleep(2) \
         return { now = paneflow.time.now(), waited = paneflow.time.monotonic() - start }",
    ));
    assert!(value["now"].as_f64().unwrap() >= before - 1.0, "{value}");
    assert_eq!(value["waited"], 2.0);
}

#[test]
fn json_takes_null_marked_arrays_and_an_indent() {
    let value = returned(run("local j = paneflow.json \
         local kept = j.decode('{\"a\": null, \"list\": []}', { keep_null = true }) \
         local plain = j.decode('[]', { mark_arrays = false }) \
         return { null = j.encode({ a = j.null }), array = j.encode(j.array({})), \
                  fresh = j.encode(j.array()), two = j.encode({ 1 }, { indent = 2 }), \
                  tab = j.encode({ 1 }, { indent = '\\t' }), pretty = j.encode({ 1 }, true), \
                  flat = j.encode({ 1 }, { indent = 0 }), \
                  kept = kept.a == j.null, list = j.encode(kept.list), plain = j.encode(plain) }"));
    assert_eq!(
        value,
        json!({
            "null": "{\"a\":null}", "array": "[]", "fresh": "[]", "two": "[\n  1\n]",
            "tab": "[\n\t1\n]", "pretty": "[\n  1\n]", "flat": "[1]",
            "kept": true, "list": "[]", "plain": "{}"
        })
    );
    let message = failed(run("paneflow.json.array(setmetatable({}, {}))"));
    assert_eq!(
        message,
        "script.lua:1: paneflow.json.array: the table already has a metatable"
    );
}

#[test]
fn bit_works_on_32_bit_integers() {
    let value = returned(run("return { \
           tobit = bit.tobit(0xffffffff), hex = bit.tohex(255), upper = bit.tohex(-1, -4), \
           bnot = bit.bnot(0), band = bit.band(0xff, 0x0f, 0x3), bor = bit.bor(1, 2, 4), \
           bxor = bit.bxor(5, 1), lshift = bit.lshift(1, 31), rshift = bit.rshift(-1, 28), \
           arshift = bit.arshift(-256, 4), rol = bit.rol(0x12345678, 8), ror = bit.ror(0x12345678, 8), \
           bswap = bit.bswap(0x01020304), float = bit.tobit(4294967297.0) }"));
    assert_eq!(
        value,
        json!({
            "tobit": -1, "hex": "000000ff", "upper": "FFFF", "bnot": -1, "band": 3, "bor": 7,
            "bxor": 4, "lshift": i32::MIN, "rshift": 15, "arshift": -16, "rol": 0x3456_7812,
            "ror": 0x7812_3456, "bswap": 0x0403_0201, "float": 1
        })
    );
}

#[test]
fn a_buffer_reads_back_what_was_written_in_place() {
    let value = returned(run("local b = buffer.create(32) \
         buffer.writeu8(b, 0, 255) buffer.writei8(b, 1, -2) buffer.writeu16(b, 2, 65535) \
         buffer.writei16(b, 4, -3) buffer.writeu32(b, 6, 4294967295) buffer.writei32(b, 10, -4) \
         buffer.writef32(b, 14, 0.5) buffer.writef64(b, 18, 0.1) buffer.writestring(b, 26, 'hello', 2) \
         local copy = buffer.create(4) buffer.fill(copy, 0, 65) buffer.copy(copy, 1, b, 26, 2) \
         local p = buffer.create(16) \
         local next = buffer.pack(p, 2, '<I2s1', 513, 'abc') \
         local number, text, after = buffer.unpack(p, 2, '<I2s1') \
         return { u8 = buffer.readu8(b, 0), i8 = buffer.readi8(b, 1), u16 = buffer.readu16(b, 2), \
                  i16 = buffer.readi16(b, 4), u32 = buffer.readu32(b, 6), i32 = buffer.readi32(b, 10), \
                  f32 = buffer.readf32(b, 14), f64 = buffer.readf64(b, 18), \
                  text = buffer.readstring(b, 26, 2), len = buffer.len(b), copy = buffer.tostring(copy), \
                  from = buffer.tostring(buffer.fromstring('raw')), \
                  packed = { next, number, text, after } }"));
    assert_eq!(
        value,
        json!({
            "u8": 255, "i8": -2, "u16": 65535, "i16": -3, "u32": 4_294_967_295_u32, "i32": -4,
            "f32": 0.5, "f64": 0.1, "text": "he", "len": 32, "copy": "AheA", "from": "raw",
            "packed": [8, 513, "abc", 8]
        })
    );
}

#[test]
fn buffers_have_bounds_and_a_total_size() {
    for (source, expected) in [
        ("buffer.readu32(buffer.create(3), 0)", "outside the buffer"),
        (
            "buffer.writeu8(buffer.create(1), 1, 0)",
            "outside the buffer",
        ),
        ("buffer.create(-1)", "whole number"),
        ("buffer.len({})", "a buffer was expected"),
        ("buffer.create(1 << 40)", "64 MiB"),
        ("buffer.create(9007199254740993 * 512)", "64 MiB"),
    ] {
        let message = failed(run(source));
        assert!(message.starts_with("script.lua:1: "), "{source}: {message}");
        assert!(message.contains(expected), "{source}: {message}");
    }
    let value = returned(run(
        "for _ = 1, 8 do local b = buffer.create(48 * 1024 * 1024) b = nil end return 'freed'",
    ));
    assert_eq!(value, "freed");
}

#[test]
fn utf8_counts_code_points() {
    assert_eq!(
        returned(run("return { utf8.len('été'), utf8.char(233) }")),
        json!([3, "é"])
    );
}

#[test]
fn os_exit_ends_the_script_and_not_the_process() {
    assert_eq!(run("os.exit(3) error('after')"), Outcome::Stopped(3));
    assert_eq!(run("pcall(os.exit) error('after')"), Outcome::Stopped(0));
    assert_eq!(run("os.exit(false)"), Outcome::Stopped(1));
    let message = failed(run("os.exit(1 << 40)"));
    assert!(message.starts_with("script.lua:1: os.exit:"), "{message}");
}

#[test]
fn print_in_a_server_script_goes_to_the_log() {
    let harness = harness_with(FakeBackend::new(), |options| options.serving = true);
    harness.run("print('one', 2, nil, true)");
    assert_eq!(
        harness.sink.logs(),
        [(Level::Info, "one\t2\tnil\ttrue".to_string())]
    );
}

#[test]
fn a_misused_function_names_the_file_and_the_line() {
    for source in [
        "paneflow.text.width({})",
        "paneflow.text.wrap('a', 0)",
        "paneflow.text.pad('a', 1.5)",
        "paneflow.text.truncate('a', -1)",
        "paneflow.text.truncate_left('a', 'x')",
        "paneflow.time.format('now')",
        "paneflow.time.format(1e18)",
        "paneflow.time.parse(1)",
        "paneflow.json.encode({}, { indent = 'x' })",
        "paneflow.json.encode({}, 4)",
        "paneflow.json.decode('1', { keep_null = 1 })",
        "paneflow.json.array('a')",
        "paneflow.lock('')",
        "paneflow.lock(1)",
        "paneflow.profile.start{ interval = 0 }",
        "paneflow.profile.start{ interval = 'fast' }",
        "paneflow.match.any('x')",
        "paneflow.match.under(1)",
        "paneflow.set('terminal.program_resume.rules', {})",
        "paneflow.host{ label = 'lab', endpoint = 'ssh://lab' }",
        "paneflow.exec.session({})",
        "paneflow.exec.session({ 'ls' }, { timeout = 'x' })",
        "paneflow.exec.session({ 'ls' }, { max_bytes = 0 })",
        "paneflow.exec.session({ 'ls' }, { env = { A = {} } })",
        "paneflow.exec.session({ 'ls' }, { surface_id = 'x' })",
        "bit.band()",
        "bit.tobit('x')",
        "paneflow.fs.read('')",
        "paneflow.fs.read(1)",
        "paneflow.fs.write('/a', 1)",
        "paneflow.fs.symlink(1, '/a')",
        "paneflow.fs.stat('/a', { follow = 1 })",
        "paneflow.fs.mkdir('/a', 1)",
    ] {
        let message = failed(run(&format!("local x = 1\n{source}")));
        assert!(message.starts_with("script.lua:2: "), "{source}: {message}");
        assert!(!message.contains('\n'), "{source}: {message}");
    }
}

#[test]
fn an_unknown_option_is_ignored_with_a_warning_that_names_the_line() {
    let harness = harness(FakeBackend::new());
    let value = returned(harness.run("return paneflow.json.encode({ 1 }, { width = 2 })"));
    assert_eq!(value, "[1]");
    assert_eq!(
        harness.sink.logs(),
        [(
            Level::Warn,
            "script.lua:1: paneflow.json.encode: ignoring unknown option width; it takes indent"
                .to_string()
        )]
    );
}

#[test]
fn a_misused_function_that_is_returned_still_names_the_file_and_a_line() {
    let expected = "paneflow.text.width: the text must be a string, not a table";
    assert_eq!(
        failed(run("local x = 1\nreturn paneflow.text.width({})")),
        format!("script.lua:2: {expected}")
    );
    let harness = harness(FakeBackend::new());
    harness.run(
        "local x = 1\npaneflow.after(0, function()\n  return paneflow.text.width({})\nend)\npaneflow.sleep(1)",
    );
    assert_eq!(
        harness.sink.reports(),
        [format!("Error in a timer: script.lua:2: {expected}")]
    );
}

#[test]
fn an_error_raised_without_a_location_is_left_as_the_script_wrote_it() {
    assert_eq!(failed(run("error('plain', 0)")), "plain");
}

#[test]
fn time_parse_takes_a_space_and_refuses_what_no_clock_shows() {
    let value = returned(run("local p = paneflow.time.parse \
         return { space = p('2026-01-31 09:30:00Z'), letter = p('2026-01-31T09:30:00Z'), \
                  leap = select('#', p('2026-01-31T09:30:60Z')), offset = select('#', p('2026-01-31T09:30:00+24:00')) }"));
    assert_eq!(value["space"], 1_769_851_800);
    assert_eq!(value["space"], value["letter"]);
    assert_eq!(value["leap"], 2);
    assert_eq!(value["offset"], 2);
}
