//! Property tests for the PS-3300 SysEx framing and program image (`ps3300_midi::sysex`): any
//! bytes decode or are refused without a panic, images round trip through both dump kinds, and
//! every mapped field takes every 7-bit value through an edit-buffer dump and reads it back.

#[path = "../../ps3300-core/tests/props/mod.rs"]
mod props;

use std::collections::BTreeSet;
use std::time::Duration;

use ps3300_core::codec::{cc_to_selector, cc_to_ten_bit, selector_to_cc};
use ps3300_core::hardware::{CcTarget, ProgramSlot};
use proptest::collection::vec;
use proptest::prelude::*;
use proptest::sample::{Index, select};
use ps3300_midi::sysex::{
    self, ByteClass, KorgExclusive, MappedPart, PACKED_PROGRAM_BYTES, PROGRAM_BYTES, ProgramImage, Ps3300Exclusive,
};
use props::Prop;

/// A message here decodes in well under a millisecond; one still decoding after this hangs.
const LIMIT: Duration = Duration::from_secs(5);

/// A program image: the blank image's block markers, every other byte drawn. The bytes come
/// eight to a drawn word, so a case draws 80 values rather than 640 (each shrinks toward 0).
fn image() -> impl Strategy<Value = ProgramImage> + Clone {
    vec(any::<u64>(), PROGRAM_BYTES.div_ceil(8)).prop_map(|words| {
        let mut b = ProgramImage::blank().as_bytes().to_vec();
        for (o, byte) in b.iter_mut().enumerate() {
            if sysex::byte_class(o) != Some(ByteClass::Marker) {
                *byte = (words[o / 8] >> (8 * (o % 8))) as u8;
            }
        }
        ProgramImage::from_bytes(&b).unwrap_or_else(|| panic!("an image with the blank's markers did not read"))
    })
}

/// One edit to a dump's bytes.
#[derive(Debug, Clone, Copy)]
enum Edit {
    /// Set the byte to this data byte.
    Set(u8),
    /// Give the byte its high bit.
    HighBit,
    /// Cut the dump at the byte (keeping at least one).
    Cut,
    /// Insert this data byte before it.
    Insert(u8),
    /// Set one of the header's first seven bytes to this data byte.
    Header(u8),
    /// Drop the last byte.
    Pop,
}

/// Bytes that are mostly SysEx: noise, short Korg frames, identity replies, and real dumps with
/// bytes flipped, cut, inserted or given a high bit.
fn message() -> impl Strategy<Value = Vec<u8>> {
    let noise = (vec(any::<u8>(), 0..=40), prop::bool::weighted(0.5)).prop_map(|(mut m, framed)| {
        if framed {
            m.insert(0, 0xF0);
            m.push(0xF7);
        }
        m
    });
    let korg = (prop_oneof![8 => (0u8..16).prop_map(|c| 0x30 | c), 2 => any::<u8>()], vec(0u8..0x80, 0..=8)).prop_map(|(id, body)| {
        let mut m = vec![0xF0, 0x42, id];
        m.extend(body);
        m.push(0xF7);
        m
    });
    let identity = (0u8..0x80, select(vec![0x00u8, 0x42, 0x41]), vec(0u8..0x80, 0..=12)).prop_map(|(dev, maker, rest)| {
        let mut m = vec![0xF0, 0x7E, dev, 0x06, 0x02, maker];
        m.extend(rest);
        m.push(0xF7);
        m
    });
    let edit = (
        any::<Index>(),
        prop_oneof![
            (0u8..0x80).prop_map(Edit::Set),
            Just(Edit::HighBit),
            Just(Edit::Cut),
            (0u8..0x80).prop_map(Edit::Insert),
            (0u8..0x80).prop_map(Edit::Header),
            Just(Edit::Pop),
        ],
    );
    let dump = (image(), 0u8..16, prop::option::weighted(0.5, (0u8..16, 0u8..16)), vec(edit, 0..=4)).prop_map(|(img, g, slot, edits)| {
        let mut m = match slot {
            None => sysex::current_dump_image(g, &img),
            Some((bank, program)) => sysex::program_dump(g, ProgramSlot::new(bank, program), &img),
        };
        for (at, e) in edits {
            let at = at.index(m.len());
            match e {
                Edit::Set(v) => m[at] = v,
                Edit::HighBit => m[at] |= 0x80,
                Edit::Cut => m.truncate(at.max(1)),
                Edit::Insert(v) => m.insert(at, v),
                Edit::Header(v) => m[at.min(6)] = v,
                Edit::Pop => {
                    m.pop();
                }
            }
            if m.is_empty() {
                break;
            }
        }
        m
    });
    prop_oneof![noise, korg, identity, dump]
}

/// Any bytes go through every decoder without a panic and in time; a Korg frame
/// that decodes encodes back to the same bytes; a dump image read keeps its markers; an
/// edit-buffer image accepted is the image `dump_image` reads from the same message. 20,000
/// cases. Seen failing with `KorgExclusive::decode`'s length check taken out (the
/// `body.len() < model_id_len + 1` refusal): shrunk to `F0 42 30 F7`, a Korg frame with no body,
/// which panicked on an index past it.
#[test]
fn any_bytes_decode_or_are_refused_in_time() {
    props::check_in_time(Prop::new(file!(), "sysex decode", 0x5E7E_0001, 20_000), LIMIT, message, |m: &Vec<u8>| {
        let _ = sysex::parse_identity_reply(m);
        for len in 0..=4 {
            if let Ok(k) = KorgExclusive::decode(m, len)
                && k.encode().as_ref() != Ok(m)
            {
                return Err(format!("decodes with {len} model bytes as {k:?}, which encodes as {:?}", k.encode()));
            }
        }
        let read = sysex::dump_image(m);
        if let Some((slot, img)) = &read {
            if ProgramImage::from_bytes(img.as_bytes()).as_ref() != Some(img) {
                return Err("an image read lost its block markers".into());
            }
            if slot.is_some_and(|s| s.bank > 15 || s.program > 15) {
                return Err(format!("slot {slot:?}"));
            }
        }
        let _ = sysex::parse_ps3300(m);
        if let Ok(v) = sysex::edit_buffer_image(m) {
            let img = ProgramImage::from_bytes(&v).ok_or("edit_buffer_image passed bytes that are not an image")?;
            if read != Some((None, img)) {
                return Err(format!("edit_buffer_image accepted it, dump_image read {read:?}"));
            }
        }
        if sysex::unpack_7bit(m).len() > m.len() {
            return Err("unpacking grew the bytes".into());
        }
        Ok(())
    });
}

/// One image sent both ways, and some loose bytes to pack.
#[derive(Debug)]
struct Sent {
    global: u8,
    slot: ProgramSlot,
    image: Vec<u8>,
    loose: Vec<u8>,
}

fn sent() -> impl Strategy<Value = Sent> {
    (0u8..16, 0u8..16, 0u8..16, image(), vec(any::<u8>(), 0..=2000)).prop_map(|(global, bank, program, image, loose)| Sent {
        global,
        slot: ProgramSlot::new(bank, program),
        image: image.as_bytes().to_vec(),
        loose,
    })
}

fn data_bytes(m: &[u8]) -> bool {
    m.len() >= 2 && m[0] == 0xF0 && m[m.len() - 1] == 0xF7 && m[1..m.len() - 1].iter().all(|&b| b < 0x80)
}

/// A program image sent as a program dump and as an edit-buffer dump reads back
/// byte for byte with its slot, as the same patch, inside a frame of data bytes; and any bytes
/// pack into 7-bit bytes, one more per seven, that unpack to themselves. 10,000 cases. Seen
/// failing with `unpack_7bit` taking each byte's high bit from the next bit of the header
/// (`msb >> (i + 1)`): shrunk to the one loose byte 128, which did not unpack to itself.
#[test]
fn an_image_round_trips_through_both_dumps() {
    props::check(Prop::new(file!(), "sysex round trip", 0x5E7E_0002, 10_000), sent(), |s: &Sent| {
        let img = ProgramImage::from_bytes(&s.image).ok_or("the drawn image does not read")?;
        let packed = sysex::pack_7bit(&s.loose);
        if packed.len() != s.loose.len() + s.loose.len().div_ceil(7) || packed.iter().any(|&b| b > 0x7F) {
            return Err(format!("{} bytes packed to {}", s.loose.len(), packed.len()));
        }
        if sysex::unpack_7bit(&packed) != s.loose {
            return Err("loose bytes did not unpack to themselves".into());
        }
        let program = sysex::program_dump(s.global, s.slot, &img);
        if !data_bytes(&program) || program.len() != 7 + 2 + PACKED_PROGRAM_BYTES + 1 {
            return Err(format!("program dump of {} bytes, framed {}", program.len(), data_bytes(&program)));
        }
        if sysex::dump_image(&program) != Some((Some(s.slot), img.clone())) {
            return Err(format!("program dump read back as {:?}", sysex::dump_image(&program).map(|(slot, i)| (slot, img.diff(&i)))));
        }
        if sysex::parse_ps3300(&program) != Some(Ps3300Exclusive::Program(s.slot, img.patch())) {
            return Err("program dump parsed as another patch".into());
        }
        let current = sysex::current_dump_image(s.global, &img);
        if !data_bytes(&current) || current.len() != 7 + PACKED_PROGRAM_BYTES + 1 {
            return Err(format!("edit-buffer dump of {} bytes", current.len()));
        }
        if sysex::dump_image(&current) != Some((None, img.clone())) || sysex::edit_buffer_image(&current) != Ok(s.image.clone()) {
            return Err("edit-buffer dump read back as another image".into());
        }
        if sysex::parse_ps3300(&current) != Some(Ps3300Exclusive::CurrentProgram(img.patch())) {
            return Err("edit-buffer dump parsed as another patch".into());
        }
        Ok(())
    });
}

/// One mapped control of the image, at its first byte.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Field {
    target: CcTarget,
    cc: u8,
    offset: usize,
    part: MappedPart,
}

/// Every mapped control, found byte by byte through `byte_class`.
fn fields() -> Vec<Field> {
    (0..PROGRAM_BYTES)
        .filter_map(|offset| match sysex::byte_class(offset) {
            Some(ByteClass::Mapped { part: MappedPart::TenBitHigh, .. }) => None,
            Some(ByteClass::Mapped { target, cc, part }) => Some(Field { target, cc, offset, part }),
            _ => None,
        })
        .collect()
}

/// The CC a field reads back after it is sent `v`: a switch is off below 64 and on (127) from
/// 64; a selector reads its position's own CC; a 10-bit field reads `v` itself.
fn reads_back(v: u8, part: MappedPart) -> u8 {
    match part {
        MappedPart::Switch => {
            if v >= 64 {
                127
            } else {
                0
            }
        }
        MappedPart::Selector(n) => selector_to_cc(cc_to_selector(v, n), n),
        _ => v,
    }
}

/// The bytes a field may change: its own, and for a 10-bit field the two low bits of the next.
fn touches_only_its_bytes(f: &Field, before: &ProgramImage, after: &ProgramImage) -> Result<(), String> {
    for o in before.diff(after) {
        let ten_bit = f.part == MappedPart::TenBitLow;
        let high = ten_bit && o == f.offset + 1;
        if o != f.offset && !high {
            return Err(format!("byte {o} changed"));
        }
        if high && (before.as_bytes()[o] ^ after.as_bytes()[o]) & MappedPart::TenBitHigh.spare_mask() != 0 {
            return Err(format!("the spare bits of byte {o} changed"));
        }
    }
    Ok(())
}

/// The exhaustive program round trip: each of the 55 mapped controls (12 on the mixer,
/// 43 on a panel, so 141 fields over the three panels) set to each of the 128 CC values, from a
/// blank image and from a drawn one, changes only its own bytes (and none of a 10-bit field's
/// spare bits), sets a 10-bit field to the CC's full-scale value, and reads back through an
/// edit-buffer dump, and through `with_patch`, as the value the synth reads, every other field
/// unchanged. 36,096 cases. Seen failing with `put_field` dropping bit 9 of a 10-bit value
/// (`(x >> 8) & 0x01`): the first 10-bit field, mixer CC 22 at byte 48, held 4 for CC 64, not 516.
/// A failure names the image (blank, or drawn from the seed it prints), the field and the value.
#[test]
fn every_field_takes_every_value_through_a_dump() {
    let all = fields();
    let mixer: BTreeSet<u8> = all.iter().filter(|f| f.target == CcTarget::Mixer).map(|f| f.cc).collect();
    let panel: BTreeSet<u8> = all.iter().filter(|f| f.target == CcTarget::Panel(0)).map(|f| f.cc).collect();
    assert_eq!((mixer.len(), panel.len(), all.len()), (12, 43, 12 + 3 * 43), "the image maps 55 controls");
    // Not a property test: every field at every value, from two images. The second is drawn by
    // proptest from a fixed seed (`PS3300_PROP_SEED` moves it).
    let drawn = Prop::new(file!(), "exhaustive round trip", 0x5E7E_0003, 1);
    let seed = drawn.seed;
    let mut cases = 0usize;
    for (name, base) in [("the blank image", ProgramImage::blank()), ("the image drawn first from the seed", drawn.draw(&image()))] {
        let before = base.patch();
        for f in &all {
            for v in 0..=127u8 {
                let at = |why: String| format!("{name} (seed {seed:#x}), {:?} cc {} at byte {} sent {v}: {why}", f.target, f.cc, f.offset);
                let want = reads_back(v, f.part);
                let mut img = base.clone();
                assert!(img.set_cc(f.target, f.cc, v), "{}", at("set_cc refused a mapped control".into()));
                if let Err(e) = touches_only_its_bytes(f, &base, &img) {
                    panic!("{}", at(e));
                }
                if f.part == MappedPart::TenBitLow && img.ten_bit(f.target, f.cc) != Some(cc_to_ten_bit(v)) {
                    panic!("{}", at(format!("holds {:?}, the CC's full-scale value is {}", img.ten_bit(f.target, f.cc), cc_to_ten_bit(v))));
                }
                let Some(Ps3300Exclusive::CurrentProgram(read)) = sysex::parse_ps3300(&sysex::current_dump_image(0, &img)) else {
                    panic!("{}", at("the edit-buffer dump did not parse".into()));
                };
                let mut hp = before.clone();
                hp.set(f.target, f.cc, v);
                let applied = base.with_patch(&hp).patch();
                for (how, p) in [("the dump", &read), ("with_patch", &applied)] {
                    if p.get(f.target, f.cc) != want {
                        panic!("{}", at(format!("{how} reads {}, the synth reads {want}", p.get(f.target, f.cc))));
                    }
                    if let Some(g) = all.iter().find(|g| (g.target, g.cc) != (f.target, f.cc) && p.get(g.target, g.cc) != before.get(g.target, g.cc)) {
                        panic!("{}", at(format!("{how} moved {:?} cc {} too", g.target, g.cc)));
                    }
                }
                cases += 1;
            }
        }
    }
    assert_eq!(cases, 2 * 141 * 128);
}
