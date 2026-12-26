//! What the host is allowed to do to this plugin, and what it gets back.

use rackforge_plugin_sdk::{
    MIDI2_FLAG_ORIGIN_7BIT, MIDI2_KIND_CONTROL_CHANGE, MidiEvent, MidiEvent2, ParallelProcessor,
    ParameterEvent,
};
mod common;
/// The plugin driven the way a host drives it, over buffers of its own.
use common::Host as Rf7Processor;
use rf7_plugin::{
    CARTRIDGE_RESOURCES, MAX_FRAMES, MAX_RESOURCE_BYTES, PARAMETER_COUNT, PARAMETER_GAIN,
    RESOURCE_CARTRIDGE, TRANSFER_BYTES, parameters,
};
use rf7_voice::{
    Cartridge, FACTORY_VOICES, MAX_VOICES, VOICES_PER_CARTRIDGE, Voice, encode_bulk_dump,
    encode_packed, encode_voice_dump, factory_voice,
};

/// One bank as a cartridge chip holds it: packed voices, no framing at all.
fn raw_bank(name: &[u8; 10]) -> Vec<u8> {
    let mut voice = factory_voice(1);
    voice.name = *name;
    let mut bytes = Vec::new();
    for _ in 0..VOICES_PER_CARTRIDGE {
        bytes.extend_from_slice(&encode_packed(&voice));
    }
    bytes
}

fn deliver(processor: &mut Rf7Processor, bytes: &[u8]) -> bool {
    deliver_to(processor, RESOURCE_CARTRIDGE, bytes)
}

fn deliver_to(processor: &mut Rf7Processor, resource: &str, bytes: &[u8]) -> bool {
    if !processor.begin_resource(resource, bytes.len() as u64) {
        return false;
    }
    for (index, chunk) in bytes.chunks(512).enumerate() {
        if !processor.write_resource((index * 512) as u64, chunk) {
            return false;
        }
    }
    processor.end_resource()
}

fn catalog(processor: &mut Rf7Processor) -> String {
    let mut buffer = [0u8; TRANSFER_BYTES];
    let length = processor
        .write_program_catalog(&mut buffer)
        .expect("a catalog must always be published");
    String::from_utf8(buffer[..length].to_vec()).expect("ASCII only")
}

const FRAMES: u32 = 128;
/// The library begins with the factory bank, which never leaves, so a
/// cartridge's first voice is the program after it.
const FIRST_CARTRIDGE_PROGRAM: usize = FACTORY_VOICES + 1;

fn program(number: usize) -> String {
    format!("program-{number:03}")
}

fn prepared() -> Rf7Processor {
    let mut processor = Rf7Processor::default();
    assert!(processor.prepare(48_000.0, MAX_FRAMES, 0, 2));
    processor
}

fn note_on(frame: u32, note: u8, velocity: u8) -> MidiEvent {
    MidiEvent::new(frame, [0x90, note, velocity], 3).expect("a valid note on")
}

fn render(processor: &mut Rf7Processor, midi: &[MidiEvent], blocks: usize) -> Vec<f32> {
    let mut collected = Vec::new();
    for block in 0..blocks {
        let mut output = vec![0.0; FRAMES as usize * 2];
        let events = if block == 0 { midi } else { &[] };
        processor.process(&[], &mut output, events, &[], FRAMES, 0, 2);
        collected.extend_from_slice(&output);
    }
    collected
}

fn peak(samples: &[f32]) -> f32 {
    samples.iter().fold(0.0f32, |peak, s| peak.max(s.abs()))
}

#[test]
fn only_a_supported_audio_configuration_is_accepted() {
    let mut processor = Rf7Processor::default();
    assert!(!processor.prepare(48_000.0, 0, 0, 2), "no frames");
    assert!(
        !processor.prepare(48_000.0, MAX_FRAMES + 1, 0, 2),
        "too many frames"
    );
    assert!(
        !processor.prepare(48_000.0, FRAMES, 1, 2),
        "this is not an effect"
    );
    assert!(!processor.prepare(48_000.0, FRAMES, 0, 0), "no output");
    assert!(!processor.prepare(48_000.0, FRAMES, 0, 3), "no such layout");
    assert!(
        !processor.prepare(1.0, FRAMES, 0, 2),
        "unusable sample rate"
    );
    assert!(processor.prepare(44_100.0, FRAMES, 0, 1));
    assert!(processor.prepare(96_000.0, FRAMES, 0, 2));
}

#[test]
fn an_unprepared_plugin_writes_silence_rather_than_refusing() {
    let mut processor = Rf7Processor::default();
    let mut output = vec![1.0; FRAMES as usize * 2];
    processor.process(&[], &mut output, &[note_on(0, 60, 100)], &[], FRAMES, 0, 2);
    assert!(output.iter().all(|sample| *sample == 0.0));
}

#[test]
fn a_note_sounds_and_both_channels_carry_it() {
    let mut processor = prepared();
    let rendered = render(&mut processor, &[note_on(0, 60, 100)], 40);
    assert!(peak(&rendered) > 0.0);
    assert!(rendered.iter().all(|sample| sample.is_finite()));
    for pair in rendered.as_chunks::<2>().0 {
        assert_eq!(pair[0], pair[1], "the two channels must be identical");
    }
}

#[test]
fn a_malformed_block_is_silenced_without_a_partial_edit() {
    let mut processor = prepared();
    let good = render(&mut processor, &[note_on(0, 60, 100)], 4);
    assert!(peak(&good) > 0.0);

    let mut processor = prepared();
    let mut output = vec![1.0; FRAMES as usize * 2];
    // A note that starts past the end of the block.
    let past_the_end = [note_on(FRAMES, 60, 100)];
    processor.process(&[], &mut output, &past_the_end, &[], FRAMES, 0, 2);
    assert!(output.iter().all(|sample| *sample == 0.0));
    // And the note was not applied behind the silence.
    assert_eq!(peak(&render(&mut processor, &[], 4)), 0.0);

    // Events out of frame order.
    let unordered = [note_on(10, 60, 100), note_on(2, 62, 100)];
    let mut output = vec![1.0; FRAMES as usize * 2];
    processor.process(&[], &mut output, &unordered, &[], FRAMES, 0, 2);
    assert!(output.iter().all(|sample| *sample == 0.0));
    assert_eq!(peak(&render(&mut processor, &[], 4)), 0.0);

    // A parameter this plugin does not have.
    let parameters = [ParameterEvent {
        frame: 0,
        index: 7,
        value: 1.0,
    }];
    let mut output = vec![1.0; FRAMES as usize * 2];
    processor.process(&[], &mut output, &[], &parameters, FRAMES, 0, 2);
    assert!(output.iter().all(|sample| *sample == 0.0));
}

#[test]
fn a_wrong_length_status_byte_is_refused() {
    let mut processor = prepared();
    let truncated = [MidiEvent::new(0, [0x90, 60, 0], 2).expect("two bytes")];
    let mut output = vec![1.0; FRAMES as usize * 2];
    processor.process(&[], &mut output, &truncated, &[], FRAMES, 0, 2);
    assert!(output.iter().all(|sample| *sample == 0.0));
    assert_eq!(peak(&render(&mut processor, &[], 4)), 0.0);
    // A two-byte program change, however, is exactly right.
    let program = [MidiEvent::new(0, [0xc0, 3, 0], 2).expect("two bytes")];
    let mut output = vec![0.0; FRAMES as usize * 2];
    processor.process(&[], &mut output, &program, &[], FRAMES, 0, 2);
    let rendered = render(&mut processor, &[note_on(0, 60, 100)], 20);
    assert!(
        peak(&rendered) > 0.0,
        "the program change should have landed"
    );
}

#[test]
fn every_declared_parameter_is_readable_writable_and_bounded() {
    let mut processor = prepared();
    assert_eq!(processor.get_parameter(parameters::FEEDBACK + 1), None);
    assert_eq!(processor.get_parameter(u32::MAX), None);
    assert!(!processor.set_parameter(PARAMETER_COUNT as u32, 0.0));

    for (index, parameter) in parameters::PARAMETERS.iter().enumerate() {
        let index = index as u32;
        assert_eq!(
            processor.get_parameter(index),
            Some(parameter.default),
            "{} does not start at its declared default",
            parameter.id
        );
        assert!(
            processor.set_parameter(index, parameter.maximum),
            "{}",
            parameter.id
        );
        assert_eq!(processor.get_parameter(index), Some(parameter.maximum));
        assert!(!processor.set_parameter(index, parameter.maximum + 0.5));
        assert!(!processor.set_parameter(index, parameter.minimum - 0.5));
        assert!(!processor.set_parameter(index, f64::NAN));
        assert_eq!(
            processor.get_parameter(index),
            Some(parameter.maximum),
            "{} moved on a refused write",
            parameter.id
        );
        assert!(processor.set_parameter(index, parameter.default));
    }
}

#[test]
fn the_gain_parameter_still_scales_the_output() {
    let mut loud = prepared();
    loud.set_parameter(PARAMETER_GAIN, 1.0);
    let full = peak(&render(&mut loud, &[note_on(0, 60, 100)], 20));
    let mut quiet = prepared();
    quiet.set_parameter(PARAMETER_GAIN, 0.5);
    let half = peak(&render(&mut quiet, &[note_on(0, 60, 100)], 20));
    assert!(
        (half * 2.0 - full).abs() < full * 0.02,
        "{half} against {full}"
    );
}

#[test]
fn muting_every_operator_silences_the_instrument() {
    let mut processor = prepared();
    for operator in 0..6 {
        assert!(processor.set_parameter(parameters::OPERATOR_FIRST + operator, 0.0));
    }
    assert_eq!(
        peak(&render(&mut processor, &[note_on(0, 60, 100)], 20)),
        0.0
    );
    assert!(processor.set_parameter(parameters::OPERATOR_FIRST, 1.0));
    assert!(peak(&render(&mut processor, &[note_on(0, 62, 100)], 20)) > 0.0);
}

#[test]
fn aftertouch_reaches_the_engine_at_both_midi_widths() {
    // Opened all the way to pitch, so pressure is unmistakable in the output.
    let sounded = |pressure: Option<MidiEvent>| {
        let mut processor = prepared();
        processor.set_parameter(parameters::AFTERTOUCH_RANGE, 1.0);
        let mut midi = vec![note_on(0, 60, 100)];
        midi.extend(pressure);
        render(&mut processor, &midi, 20)
    };
    let idle = sounded(None);
    let pressed = sounded(Some(
        MidiEvent::new(0, [0xd0, 127, 0], 2).expect("channel pressure is two bytes"),
    ));
    assert_ne!(idle, pressed, "channel pressure should be heard");

    // A three-byte channel pressure is malformed and silences the block.
    let mut processor = prepared();
    let malformed = [MidiEvent::new(0, [0xd0, 127, 0], 3).expect("three bytes")];
    let mut output = vec![1.0; FRAMES as usize * 2];
    processor.process(&[], &mut output, &malformed, &[], FRAMES, 0, 2);
    assert!(output.iter().all(|sample| *sample == 0.0));
}

#[test]
fn state_round_trips_and_a_broken_state_changes_nothing() {
    let expected = 16 + PARAMETER_COUNT * 8;
    let mut processor = prepared();
    processor.set_parameter(PARAMETER_GAIN, 0.75);
    processor.set_parameter(parameters::BEND_RANGE, 12.0);
    processor.set_parameter(parameters::BRIGHTNESS, 1.5);
    processor.set_parameter(parameters::OPERATOR_FIRST + 2, 0.0);
    assert!(processor.load_preset("program-005"));
    let mut saved = [0u8; 512];
    let length = processor.save_state(&mut saved).expect("state must fit");
    assert_eq!(length, expected);
    // A buffer that cannot hold the whole state writes none of it.
    assert_eq!(processor.save_state(&mut [0u8; 8]), None);

    let mut restored = prepared();
    assert!(restored.load_state(&saved[..length]));
    assert_eq!(restored.get_parameter(PARAMETER_GAIN), Some(0.75));
    assert_eq!(restored.get_parameter(parameters::BEND_RANGE), Some(12.0));
    assert_eq!(restored.get_parameter(parameters::BRIGHTNESS), Some(1.5));
    assert_eq!(
        restored.get_parameter(parameters::OPERATOR_FIRST + 2),
        Some(0.0)
    );

    let mut untouched = prepared();
    untouched.set_parameter(PARAMETER_GAIN, 1.5);
    let refused: [(&str, Vec<u8>); 6] = [
        ("empty", Vec::new()),
        ("short", saved[..length - 1].to_vec()),
        ("wrong magic", {
            let mut bytes = saved[..length].to_vec();
            bytes[0] = b'X';
            bytes
        }),
        ("unknown version", {
            let mut bytes = saved[..length].to_vec();
            bytes[4] = 99;
            bytes
        }),
        ("impossible count", {
            let mut bytes = saved[..length].to_vec();
            bytes[12..16].copy_from_slice(&99u32.to_le_bytes());
            bytes
        }),
        ("a value out of its range", {
            let mut bytes = saved[..length].to_vec();
            bytes[16..24].copy_from_slice(&99.0f64.to_le_bytes());
            bytes
        }),
    ];
    for (reason, bytes) in refused {
        assert!(!untouched.load_state(&bytes), "{reason} was accepted");
    }
    assert_eq!(untouched.get_parameter(PARAMETER_GAIN), Some(1.5));
}

#[test]
fn a_state_written_by_the_first_version_still_opens() {
    // Twenty bytes: magic, version 1, a gain and a program. Everything the
    // first release never had comes back at its default.
    let mut first = [0u8; 20];
    first[..4].copy_from_slice(b"RF7A");
    first[4..8].copy_from_slice(&1u32.to_le_bytes());
    first[8..16].copy_from_slice(&0.6f64.to_le_bytes());
    first[16..20].copy_from_slice(&4u32.to_le_bytes());

    let mut processor = prepared();
    processor.set_parameter(parameters::BRIGHTNESS, 2.0);
    assert!(processor.load_state(&first));
    assert_eq!(processor.get_parameter(PARAMETER_GAIN), Some(0.6));
    assert_eq!(processor.get_parameter(parameters::BRIGHTNESS), Some(1.0));
    assert!(peak(&render(&mut processor, &[note_on(0, 60, 100)], 20)) > 0.0);

    // A program past anything RF-7 could ever offer is refused outright.
    let mut impossible = first;
    impossible[16..20].copy_from_slice(&(MAX_VOICES as u32).to_le_bytes());
    assert!(!processor.load_state(&impossible));

    // One that merely outruns the current library is clamped instead: the
    // level and the controls in that state are worth keeping either way.
    let mut beyond = first;
    beyond[16..20].copy_from_slice(&40u32.to_le_bytes());
    assert!(processor.load_state(&beyond));
    assert_eq!(processor.get_parameter(PARAMETER_GAIN), Some(0.6));
    assert!(peak(&render(&mut processor, &[note_on(0, 60, 100)], 20)) > 0.0);
}

#[test]
fn only_this_plugins_program_identifiers_are_accepted() {
    let mut processor = prepared();
    assert_eq!(processor.program_count(), FACTORY_VOICES);
    assert!(processor.load_preset("program-001"));
    assert!(processor.load_preset("program-038"));
    // Well-formed, but this library has no thirty-ninth voice.
    assert!(!processor.load_preset("program-039"));
    assert!(!processor.load_preset("program-128"));
    assert!(!processor.load_preset("program-129"));
    assert!(
        !processor.load_preset("program-01"),
        "the old two-digit form"
    );
    assert!(!processor.load_preset("voice-001"));
    assert!(!processor.load_preset(""));

    // A cartridge makes the further slots real, behind the factory bank.
    assert!(deliver(&mut processor, &raw_bank(b"LOADED    ")));
    let last = FACTORY_VOICES + VOICES_PER_CARTRIDGE;
    assert_eq!(processor.program_count(), last);
    assert!(processor.load_preset(&program(last)));
    assert!(!processor.load_preset(&program(last + 1)));
}

#[test]
fn the_catalog_fits_the_declared_transfer_buffer() {
    let mut processor = prepared();
    let mut buffer = [0u8; TRANSFER_BYTES];
    let length = processor
        .write_program_catalog(&mut buffer)
        .expect("a catalog must always be published");
    assert!(length <= TRANSFER_BYTES);
    let json = std::str::from_utf8(&buffer[..length]).expect("ASCII only");
    assert_eq!(json.matches("\"id\":\"program-").count(), FACTORY_VOICES);
    assert!(json.contains("RF TINES"));
    assert!(
        !json.contains("program-039"),
        "a cartridge and a second bank of six, no padding past them"
    );
}

#[test]
fn a_cartridge_arrives_in_pieces_and_becomes_the_programs() {
    let mut voices = [factory_voice(1); VOICES_PER_CARTRIDGE];
    voices[0].name = *b"USER TONE ";
    let dump = encode_bulk_dump(&Cartridge::from_voices(voices), 0);

    let mut processor = prepared();
    assert!(deliver(&mut processor, &dump));
    let json = catalog(&mut processor);
    assert!(json.contains("USER TONE"), "{json}");
    // The factory bank is still in front of it, as it always is.
    assert!(json.contains("RF TINES"));
    assert_eq!(
        processor.program_count(),
        FACTORY_VOICES + VOICES_PER_CARTRIDGE
    );
    assert!(processor.load_preset("program-001"));
    assert!(peak(&render(&mut processor, &[note_on(0, 60, 100)], 20)) > 0.0);
}

#[test]
fn a_chip_image_with_no_framing_at_all_is_read() {
    // A cartridge ROM dumped from its own chip: no System Exclusive header,
    // no checksum, nothing but packed voices.
    let mut processor = prepared();
    assert!(deliver(&mut processor, &raw_bank(b"FROM A ROM")));
    assert_eq!(
        processor.program_count(),
        FACTORY_VOICES + VOICES_PER_CARTRIDGE
    );
    assert!(catalog(&mut processor).contains("FROM A ROM"));
    assert!(processor.load_preset(&program(FIRST_CARTRIDGE_PROGRAM + 19)));
    assert!(peak(&render(&mut processor, &[note_on(0, 60, 100)], 20)) > 0.0);
}

#[test]
fn two_banks_become_sixty_four_programs() {
    let mut bytes = raw_bank(b"BANK ONE  ");
    bytes.extend_from_slice(&raw_bank(b"BANK TWO  "));
    let mut processor = prepared();
    assert!(deliver(&mut processor, &bytes));
    assert_eq!(processor.program_count(), FACTORY_VOICES + 64);
    let json = catalog(&mut processor);
    assert!(json.contains("BANK ONE"));
    assert!(json.contains("BANK TWO"));
    let last = program(FACTORY_VOICES + 64);
    assert!(json.contains(&format!("\"id\":\"{last}\"")));
    assert!(processor.load_preset(&last));
    assert!(peak(&render(&mut processor, &[note_on(0, 60, 100)], 20)) > 0.0);
}

/// A cartridge as it is published: a ZIP holding the two banks and the same
/// voices again under the other formats' names.
#[test]
fn a_zip_of_banks_installs_as_the_banks_inside_it() {
    /// One entry, kept as it is, and the directory record that finds it.
    fn add(archive: &mut Vec<u8>, directory: &mut Vec<u8>, name: &str, data: &[u8]) {
        let offset = archive.len() as u32;
        let (name, length) = (name.as_bytes(), data.len() as u32);
        let crc = rf7_voice::zip::crc32(data);
        archive.extend_from_slice(b"PK");
        archive.extend_from_slice(&20_u16.to_le_bytes());
        archive.extend_from_slice(&[0; 8]);
        archive.extend_from_slice(&crc.to_le_bytes());
        archive.extend_from_slice(&length.to_le_bytes());
        archive.extend_from_slice(&length.to_le_bytes());
        archive.extend_from_slice(&(name.len() as u16).to_le_bytes());
        archive.extend_from_slice(&0_u16.to_le_bytes());
        archive.extend_from_slice(name);
        archive.extend_from_slice(data);

        directory.extend_from_slice(b"PK");
        directory.extend_from_slice(&20_u16.to_le_bytes());
        directory.extend_from_slice(&20_u16.to_le_bytes());
        directory.extend_from_slice(&[0; 8]);
        directory.extend_from_slice(&crc.to_le_bytes());
        directory.extend_from_slice(&length.to_le_bytes());
        directory.extend_from_slice(&length.to_le_bytes());
        directory.extend_from_slice(&(name.len() as u16).to_le_bytes());
        directory.extend_from_slice(&[0; 12]);
        directory.extend_from_slice(&offset.to_le_bytes());
        directory.extend_from_slice(name);
    }

    let (mut archive, mut directory) = (Vec::new(), Vec::new());
    let entries: [(&str, Vec<u8>); 4] = [
        ("ROM1/ROM1B.syx", raw_bank(b"BANK TWO  ")),
        ("ROM1/ROM1A.syx", raw_bank(b"BANK ONE  ")),
        ("ROM1/ROM1A.mid", raw_bank(b"BANK ONE  ")),
        ("ROM1/readme.txt", b"the master group".to_vec()),
    ];
    for (name, data) in &entries {
        add(&mut archive, &mut directory, name, data);
    }
    let (offset, size) = (archive.len() as u32, directory.len() as u32);
    archive.extend_from_slice(&directory);
    archive.extend_from_slice(b"PK");
    archive.extend_from_slice(&0_u32.to_le_bytes());
    archive.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    archive.extend_from_slice(&(entries.len() as u16).to_le_bytes());
    archive.extend_from_slice(&size.to_le_bytes());
    archive.extend_from_slice(&offset.to_le_bytes());
    archive.extend_from_slice(&0_u16.to_le_bytes());

    let mut processor = prepared();
    assert!(deliver(&mut processor, &archive));
    // The two dumps, in the order their names sort in, and nothing from the
    // copy of bank one that sits beside them under another extension.
    assert_eq!(processor.program_count(), FACTORY_VOICES + 64);
    let json = catalog(&mut processor);
    assert!(json.contains("BANK ONE") && json.contains("BANK TWO"));
    assert!(processor.load_preset(&program(FIRST_CARTRIDGE_PROGRAM)));
    assert!(peak(&render(&mut processor, &[note_on(0, 60, 100)], 20)) > 0.0);

    // An archive with no cartridge in it changes nothing.
    let mut processor = prepared();
    assert!(!deliver(&mut processor, b"PK                "));
    assert_eq!(processor.program_count(), FACTORY_VOICES);
}

/// The bays are a rack: what plays is all of them in order, and changing one
/// leaves the others exactly where they were.
#[test]
fn the_bays_play_in_order_and_do_not_disturb_each_other() {
    let mut processor = prepared();
    assert_eq!(processor.program_count(), FACTORY_VOICES);

    // A cartridge in bay three, while one and two are empty.
    assert!(deliver_to(
        &mut processor,
        CARTRIDGE_RESOURCES[2],
        &raw_bank(b"THIRD BAY ")
    ));
    assert_eq!(
        processor.program_count(),
        FACTORY_VOICES + VOICES_PER_CARTRIDGE
    );
    assert_eq!(processor.bays()[2], VOICES_PER_CARTRIDGE);
    let json = catalog(&mut processor);
    assert!(json.contains("\"id\":\"bank-3\",\"name\":\"Cartridge 3\""));
    assert!(json.contains("bank-factory"), "the factory bank stays");

    // One in bay one goes in front of bay three, and behind the factory
    // bank, which nothing goes in front of.
    assert!(deliver_to(
        &mut processor,
        CARTRIDGE_RESOURCES[0],
        &raw_bank(b"FIRST BAY ")
    ));
    assert_eq!(
        processor.program_count(),
        FACTORY_VOICES + 2 * VOICES_PER_CARTRIDGE
    );
    let json = catalog(&mut processor);
    assert!(json.contains("\"id\":\"program-001\",\"name\":\"RF TINES\""));
    let first = program(FIRST_CARTRIDGE_PROGRAM);
    assert!(json.contains(&format!("\"id\":\"{first}\",\"name\":\"FIRST BAY\"")));
    let third = program(FIRST_CARTRIDGE_PROGRAM + VOICES_PER_CARTRIDGE);
    assert!(json.contains(&format!("\"id\":\"{third}\",\"name\":\"THIRD BAY\"")));

    // Replacing bay one with a longer cartridge pushes bay three along.
    let mut two_banks = raw_bank(b"WIDER ONE ");
    two_banks.extend_from_slice(&raw_bank(b"WIDER TWO "));
    assert!(deliver_to(
        &mut processor,
        CARTRIDGE_RESOURCES[0],
        &two_banks
    ));
    assert_eq!(
        processor.program_count(),
        FACTORY_VOICES + 3 * VOICES_PER_CARTRIDGE
    );
    let json = catalog(&mut processor);
    let third = program(FIRST_CARTRIDGE_PROGRAM + 2 * VOICES_PER_CARTRIDGE);
    assert!(json.contains(&format!("\"id\":\"{third}\",\"name\":\"THIRD BAY\"")));
    assert!(processor.load_preset(&third));
    assert!(peak(&render(&mut processor, &[note_on(0, 60, 100)], 20)) > 0.0);

    // Eight bays behind the factory bank, and a ninth resource is not ours.
    let mut processor = prepared();
    for resource in CARTRIDGE_RESOURCES {
        assert!(deliver_to(
            &mut processor,
            resource,
            &raw_bank(b"EVERY BAY ")
        ));
    }
    assert_eq!(
        processor.program_count(),
        FACTORY_VOICES + CARTRIDGE_RESOURCES.len() * VOICES_PER_CARTRIDGE
    );
    assert!(processor.program_count() <= MAX_VOICES);
    assert!(!processor.begin_resource("cartridge-9", 16));
}

#[test]
fn a_library_larger_than_rf7_offers_is_capped_rather_than_refused() {
    let mut bytes = Vec::new();
    for _ in 0..10 {
        bytes.extend_from_slice(&raw_bank(b"MANY      "));
    }
    let mut processor = prepared();
    assert!(deliver(&mut processor, &bytes));
    assert_eq!(processor.program_count(), MAX_VOICES);
    assert!(processor.load_preset("program-256"));
}

#[test]
fn a_single_voice_dump_is_a_library_of_one() {
    let mut voice = Voice::init();
    voice.name = *b"ONE VOICE ";
    voice.operators[0].output_level = 99;
    let mut processor = prepared();
    assert!(deliver(&mut processor, &encode_voice_dump(&voice, 0)));
    assert_eq!(processor.program_count(), FACTORY_VOICES + 1);
    let json = catalog(&mut processor);
    assert_eq!(json.matches("ONE VOICE").count(), 1);
    assert!(
        !json.contains(&program(FIRST_CARTRIDGE_PROGRAM + 1)),
        "one voice is one program"
    );
    assert!(processor.load_preset(&program(FIRST_CARTRIDGE_PROGRAM)));
    assert!(peak(&render(&mut processor, &[note_on(0, 60, 100)], 20)) > 0.0);
}

#[test]
fn a_cartridge_that_does_not_arrive_cleanly_is_refused() {
    let dump = encode_bulk_dump(
        &Cartridge::from_voices([factory_voice(2); VOICES_PER_CARTRIDGE]),
        0,
    );

    let mut processor = prepared();
    assert!(
        !processor.begin_resource("something-else", 16),
        "not our resource"
    );
    assert!(
        !processor.begin_resource(RESOURCE_CARTRIDGE, MAX_RESOURCE_BYTES as u64 + 1),
        "larger than RF-7 will buffer"
    );
    assert!(!processor.write_resource(0, &dump), "no delivery was begun");

    assert!(processor.begin_resource(RESOURCE_CARTRIDGE, dump.len() as u64));
    assert!(
        !processor.write_resource(64, &dump[64..]),
        "a gap is not sequential"
    );
    assert!(!processor.end_resource(), "the delivery already failed");

    // Bytes that are not a dump at all.
    assert!(processor.begin_resource(RESOURCE_CARTRIDGE, 8));
    assert!(processor.write_resource(0, b"not sysex"[..8].as_ref()));
    assert!(!processor.end_resource());

    // A dump with one payload byte edited, so only the checksum can catch it.
    let mut edited = dump;
    edited[100] ^= 1;
    assert!(processor.begin_resource(RESOURCE_CARTRIDGE, edited.len() as u64));
    assert!(processor.write_resource(0, &edited));
    assert!(!processor.end_resource());

    // A length that is not any shape RF-7 recognises.
    assert!(!deliver(&mut processor, &vec![0u8; 5000]));

    // Through all of that the factory programs are still the ones offered.
    assert!(catalog(&mut processor).contains("RF TINES"));
    assert_eq!(processor.program_count(), FACTORY_VOICES);
}

#[test]
fn reset_stops_every_sounding_note() {
    let mut processor = prepared();
    let mut midi = Vec::new();
    for note in 60..70 {
        midi.push(note_on(0, note, 100));
    }
    assert!(peak(&render(&mut processor, &midi, 4)) > 0.0);
    processor.reset();
    assert_eq!(peak(&render(&mut processor, &[], 4)), 0.0);
}

/// The modulation wheel reaches the pitch at both MIDI widths: a held note
/// on RF ORGAN with the wheel up differs from the same note without it, and
/// the wide and the narrow wheel give the same result.
#[test]
fn the_modulation_wheel_reaches_the_pitch_at_both_midi_widths() {
    let wheel_narrow = [MidiEvent::new(0, [0xb0, 1, 127], 3).unwrap()];
    let wheel_wide = [MidiEvent2 {
        frame: 0,
        kind: MIDI2_KIND_CONTROL_CHANGE,
        channel: 0,
        index: 1,
        flags: MIDI2_FLAG_ORIGIN_7BIT,
        value: 127 << 25,
        extra: 0,
    }];
    let render_with = |narrow: &[MidiEvent], wide: &[MidiEvent2]| {
        let mut processor = prepared();
        assert!(processor.load_preset("program-007"), "RF ORGAN");
        let mut collected = Vec::new();
        for block in 0..40 {
            let mut output = vec![0.0; FRAMES as usize * 2];
            let mut events = vec![note_on(0, 69, 100)];
            if block == 0 {
                events.extend_from_slice(narrow);
            }
            let midi2 = if block == 0 { wide } else { &[] };
            processor.process_wide(
                &[],
                &mut output,
                &events[..if block == 0 { events.len() } else { 0 }],
                midi2,
                &[],
                FRAMES,
                0,
                2,
            );
            collected.extend_from_slice(&output);
        }
        collected
    };
    let plain = render_with(&[], &[]);
    let narrow = render_with(&wheel_narrow, &[]);
    let wide = render_with(&[], &wheel_wide);
    let difference = |a: &[f32], b: &[f32]| {
        a.iter()
            .zip(b)
            .map(|(x, y)| (x - y).abs())
            .fold(0.0f32, f32::max)
    };
    let tail = plain.len() / 2;
    assert!(
        difference(&plain[tail..], &narrow[tail..]) > 0.05,
        "the wheel moved nothing: {}",
        difference(&plain[tail..], &narrow[tail..])
    );
    assert!(
        difference(&narrow[tail..], &wide[tail..]) < 1e-4,
        "the wide wheel differs from the narrow one"
    );
}
