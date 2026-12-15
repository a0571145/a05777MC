//! Minecraft 1.8.9 Named Binary Tag (NBT) codec and SNBT formatter.

pub mod io;
pub mod snbt;
pub mod tag;

pub use io::{
    decode_modified_utf8, encode_modified_utf8, from_bytes, from_bytes_with_budget,
    from_gzip_bytes, from_gzip_bytes_with_budget, from_gzip_bytes_with_limit, from_network_bytes,
    from_network_bytes_with_budget, from_zlib_bytes, from_zlib_bytes_with_budget,
    from_zlib_bytes_with_limit, read_named_compound, read_named_tag_with_budget,
    read_nameless_compound, read_network_tag_with_budget, to_bytes, to_gzip_bytes,
    to_network_bytes, to_zlib_bytes, write_named_compound, write_nameless_compound, NbtBudget,
    NbtError, DEFAULT_NETWORK_NBT_BUDGET_BYTES, DEFAULT_NETWORK_NBT_BUDGET_NODES,
    DISK_NBT_BUDGET_BYTES, DISK_NBT_BUDGET_NODES, MAX_DECOMPRESSED_NBT_BYTES, MAX_NBT_DEPTH,
    NETWORK_NBT_BUDGET_BYTES, NETWORK_NBT_BUDGET_NODES,
};
pub use snbt::to_snbt;
pub use tag::{NbtCompound, NbtTag};

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_compound() -> NbtCompound {
        let mut root = NbtCompound::new();
        root.insert("byteVal", 42i8);
        root.insert("negByte", -128i8);
        root.insert("shortVal", -12345i16);
        root.insert("intVal", 1_234_567_890i32);
        root.insert("longVal", -9_000_000_000_000i64);
        root.insert("floatVal", 3.25f32);
        root.insert("doubleVal", -123.456_789f64);
        root.insert("byteArray", vec![1i8, -2, 3, 127, -128]);
        root.insert("stringVal", "Hello Minecraft 1.8.9!");
        root.insert("intArray", vec![10i32, -20, 300, 0]);
        root.insert(
            "emptyList",
            NbtTag::List(Vec::new()),
        );
        root.insert(
            "stringList",
            NbtTag::List(vec![
                NbtTag::String("alpha".into()),
                NbtTag::String("beta".into()),
            ]),
        );

        let mut nested1 = NbtCompound::new();
        nested1.insert("id", "minecraft:stone");
        nested1.insert("Count", 64i8);

        let mut nested2 = NbtCompound::new();
        nested2.insert("id", "minecraft:diamond_sword");
        nested2.insert("Damage", 0i16);

        root.insert(
            "nestedList",
            NbtTag::List(vec![NbtTag::Compound(nested1), NbtTag::Compound(nested2)]),
        );

        let mut sub = NbtCompound::new();
        sub.insert("flag", true);
        root.insert("sub", sub);
        root
    }

    #[test]
    fn all_tags_binary_round_trip() {
        let root = sample_compound();
        let bytes = to_bytes("Level", &root).expect("serialize");
        let (name, decoded) = from_bytes(&bytes).expect("deserialize");
        assert_eq!(name, "Level");
        assert_eq!(decoded, root);

        assert_eq!(decoded.get_byte("byteVal"), Some(42));
        assert_eq!(decoded.get_byte("negByte"), Some(-128));
        assert_eq!(decoded.get_short("shortVal"), Some(-12345));
        assert_eq!(decoded.get_int("intVal"), Some(1_234_567_890));
        assert_eq!(decoded.get_long("longVal"), Some(-9_000_000_000_000));
        assert_eq!(decoded.get_float("floatVal"), Some(3.25));
        assert_eq!(decoded.get_double("doubleVal"), Some(-123.456_789));
        assert_eq!(
            decoded.get_byte_array("byteArray"),
            Some(&[1i8, -2, 3, 127, -128][..])
        );
        assert_eq!(decoded.get_str("stringVal"), Some("Hello Minecraft 1.8.9!"));
        assert_eq!(decoded.get_int_array("intArray"), Some(&[10, -20, 300, 0][..]));
        assert_eq!(decoded.get_list("emptyList").map(|l| l.len()), Some(0));
        assert_eq!(decoded.get_list("stringList").map(|l| l.len()), Some(2));
        assert_eq!(
            decoded.get_compound("sub").and_then(|c| c.get_byte("flag")),
            Some(1)
        );
    }

    #[test]
    fn compound_insert_and_remove() {
        let mut c = NbtCompound::new();
        assert!(c.is_empty());
        assert_eq!(c.insert("a", 10i32), None);
        assert_eq!(c.insert("a", 20i32), Some(NbtTag::Int(10)));
        assert_eq!(c.get_int("a"), Some(20));
        assert_eq!(c.len(), 1);
        assert_eq!(c.remove("a"), Some(NbtTag::Int(20)));
        assert!(c.is_empty());
    }

    #[test]
    fn modified_utf8_round_trip_and_vectors() {
        // NUL character must encode as 0xC0 0x80.
        let nul_encoded = encode_modified_utf8("\0").unwrap();
        assert_eq!(nul_encoded, vec![0xC0, 0x80]);
        assert_eq!(decode_modified_utf8(&nul_encoded).unwrap(), "\0");

        // Supplementary plane emoji (U+1F600) must encode as 6-byte CESU-8 surrogate pair.
        let emoji = "hi \0 \u{00E9} \u{6771}\u{4EAC} \u{1F600}!";
        let encoded = encode_modified_utf8(emoji).unwrap();
        assert!(!encoded.contains(&0x00));
        assert_eq!(decode_modified_utf8(&encoded).unwrap(), emoji);

        // Full NBT compound round-trip with Modified UTF-8 in both key and value.
        let mut c = NbtCompound::new();
        c.insert("key\0name", emoji);
        let bytes = to_bytes("root\u{1F600}", &c).unwrap();
        let (rname, decoded) = from_bytes(&bytes).unwrap();
        assert_eq!(rname, "root\u{1F600}");
        assert_eq!(decoded.get_str("key\0name"), Some(emoji));
    }

    #[test]
    fn gzip_and_zlib_round_trips() {
        let root = sample_compound();

        let gz = to_gzip_bytes("", &root).unwrap();
        assert_eq!(&gz[..2], &[0x1f, 0x8b]);
        let (gz_name, gz_decoded) = from_gzip_bytes(&gz).unwrap();
        assert_eq!(gz_name, "");
        assert_eq!(gz_decoded, root);

        let zl = to_zlib_bytes("Chunk", &root).unwrap();
        let (zl_name, zl_decoded) = from_zlib_bytes(&zl).unwrap();
        assert_eq!(zl_name, "Chunk");
        assert_eq!(zl_decoded, root);
    }

    #[test]
    fn snbt_formatting() {
        let mut c = NbtCompound::new();
        c.insert("x", 10i32);
        c.insert("flag", 1i8);
        c.insert("name", "Bob \"The Builder\"");
        c.insert("weird key", 5i16);
        c.insert("bytes", vec![1i8, -2]);
        c.insert("ints", vec![3i32, 4]);
        let s = c.to_snbt();
        assert!(s.contains("x:10"));
        assert!(s.contains("flag:1b"));
        assert!(s.contains("name:\"Bob \\\"The Builder\\\"\""));
        assert!(s.contains("\"weird key\":5s"));
        assert!(s.contains("bytes:[B;1b,-2b]"));
        assert!(s.contains("ints:[I;3,4]"));
    }

    #[test]
    fn malformed_input_errors() {
        // Empty input -> UnexpectedEof
        assert!(matches!(from_bytes(&[]), Err(NbtError::UnexpectedEof)));

        // Non-compound root tag (e.g. Int tag 3)
        assert!(matches!(
            from_bytes(&[3, 0, 0, 0, 0, 0, 1]),
            Err(NbtError::ExpectedRootCompound(3))
        ));

        // Invalid tag id inside compound
        let bad_tag = [10, 0, 0, 99, 0, 1, b'a'];
        assert!(matches!(
            from_bytes(&bad_tag),
            Err(NbtError::InvalidTagId(99))
        ));

        // Negative byte array length
        let neg_len = [
            10, 0, 0, // root compound ""
            7, 0, 1, b'a', // TAG_Byte_Array "a"
            0xFF, 0xFF, 0xFF, 0xFF, // length = -1
            0,
        ];
        assert!(matches!(
            from_bytes(&neg_len),
            Err(NbtError::NegativeLength(-1))
        ));

        // Truncated payload
        let truncated = [10, 0, 0, 3, 0, 1, b'x', 0, 1];
        assert!(matches!(
            from_bytes(&truncated),
            Err(NbtError::UnexpectedEof)
        ));

        // Heterogeneous list rejected on write
        let mut bad_list = NbtCompound::new();
        bad_list.insert("mix", NbtTag::List(vec![NbtTag::Byte(1), NbtTag::Int(2)]));
        assert!(matches!(
            to_bytes("", &bad_list),
            Err(NbtError::HeterogeneousList)
        ));

        // Invalid Modified UTF-8 raw NUL byte or unpaired surrogate
        assert!(matches!(
            decode_modified_utf8(&[0x00]),
            Err(NbtError::InvalidModifiedUtf8(_))
        ));
        assert!(matches!(
            decode_modified_utf8(&[0xED, 0xA0, 0x80]),
            Err(NbtError::InvalidModifiedUtf8(_))
        ));
        // Overlong 2-byte ('a' encoded as 0xC1 0xA1) and overlong 3-byte (0xE0 0x80 0x80)
        assert!(matches!(
            decode_modified_utf8(&[0xC1, 0xA1]),
            Err(NbtError::InvalidModifiedUtf8(_))
        ));
        assert!(matches!(
            decode_modified_utf8(&[0xE0, 0x80, 0x80]),
            Err(NbtError::InvalidModifiedUtf8(_))
        ));
        assert!(matches!(
            decode_modified_utf8(&[0xE0, 0x9F, 0xBF]),
            Err(NbtError::InvalidModifiedUtf8(_))
        ));
    }

    #[test]
    fn network_nameless_compound_round_trip() {
        let root = sample_compound();
        let bytes = to_network_bytes(&root).expect("serialize network NBT");
        assert_eq!(bytes[0], 10);
        let decoded = from_network_bytes(&bytes).expect("deserialize network NBT");
        assert_eq!(decoded, root);

        let empty = NbtCompound::new();
        assert_eq!(to_network_bytes(&empty).unwrap(), vec![10, 0]);
        assert_eq!(from_network_bytes(&[10, 0]).unwrap(), empty);
        assert!(matches!(from_network_bytes(&[]), Err(NbtError::UnexpectedEof)));
        assert!(matches!(
            from_network_bytes(&[3, 0, 0, 0, 0]),
            Err(NbtError::ExpectedRootCompound(3))
        ));
    }

    #[test]
    fn huge_array_length_on_short_input_returns_eof_without_oom() {
        for tag_id in [7u8, 11, 12] {
            let crafted = [
                10, 0, 0, // root compound ""
                tag_id, 0, 1, b'a', // array tag "a"
                0x7F, 0xFF, 0xFF, 0xFF, // length = i32::MAX
                0x01, 0x02, // truncated payload
            ];
            assert!(matches!(from_bytes(&crafted), Err(NbtError::UnexpectedEof)));
        }
    }

    #[test]
    fn long_array_round_trip_and_snbt() {
        let mut root = NbtCompound::new();
        root.insert("longs", vec![1i64, -2, i64::MAX, i64::MIN]);
        root.insert("ctrl", "a\0b\x08c");

        let bytes = to_bytes("Test", &root).expect("serialize");
        let (name, decoded) = from_bytes(&bytes).expect("deserialize");
        assert_eq!(name, "Test");
        assert_eq!(
            decoded.get_long_array("longs"),
            Some(&[1i64, -2, i64::MAX, i64::MIN][..])
        );
        let snbt = decoded.to_snbt();
        assert!(snbt.contains("longs:[L;1L,-2L,9223372036854775807L,-9223372036854775808L]"));
        assert!(snbt.contains("ctrl:\"a\\u0000b\\bc\""));
    }

    #[test]
    fn decompression_bombs_rejected_by_size_limit() {
        let mut root = NbtCompound::new();
        root.insert("payload", vec![0i8; 64 * 1024]);
        let gz = to_gzip_bytes("bomb", &root).expect("gzip");
        let zl = to_zlib_bytes("bomb", &root).expect("zlib");

        assert!(matches!(
            from_gzip_bytes_with_limit(&gz, 4096),
            Err(NbtError::DecompressedTooLarge(4096))
        ));
        assert!(matches!(
            from_zlib_bytes_with_limit(&zl, 4096),
            Err(NbtError::DecompressedTooLarge(4096))
        ));
        assert!(from_gzip_bytes_with_limit(&gz, 128 * 1024).is_ok());
        assert!(from_zlib_bytes_with_limit(&zl, 128 * 1024).is_ok());
    }

    fn build_nested_list_bytes(depth: usize, network: bool) -> Vec<u8> {
        // Root TAG_Compound (depth 0) -> entry "l" (depth 1) -> nested TAG_List of len 1 ...
        // Total nested TAG_List headers = depth (innermost is empty TAG_List of TAG_End).
        let mut out = Vec::new();
        out.push(10); // TAG_Compound
        if !network {
            out.extend_from_slice(&[0, 0]); // empty root name
        }
        out.push(9); // TAG_List
        out.extend_from_slice(&[0, 1, b'l']); // key "l"
        for _ in 1..depth {
            out.push(9); // elem_id = TAG_List
            out.extend_from_slice(&1i32.to_be_bytes());
        }
        // Innermost empty list
        out.push(0); // elem_id = TAG_End
        out.extend_from_slice(&0i32.to_be_bytes());
        out.push(0); // end root compound
        out
    }

    fn build_nested_compound_bytes(depth: usize, network: bool) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(10); // root TAG_Compound (depth 0)
        if !network {
            out.extend_from_slice(&[0, 0]); // empty root name
        }
        for _ in 0..depth {
            out.push(10); // nested TAG_Compound
            out.extend_from_slice(&[0, 1, b'c']); // key "c"
        }
        // Close all nested compounds + root
        out.resize(out.len() + depth + 1, 0);
        out
    }

    #[test]
    fn max_depth_512_list_and_compound_no_stack_overflow_on_2mib_thread() {
        let handle = std::thread::Builder::new()
            .name("nbt-2mib-stack-test".into())
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                // Exactly MAX_NBT_DEPTH (512) nested lists must decode cleanly
                let list_512 = build_nested_list_bytes(MAX_NBT_DEPTH, false);
                let (_, decoded_list) = from_bytes(&list_512).expect("512-deep list must decode");
                let snbt_list = decoded_list.to_snbt();
                assert!(snbt_list.starts_with("{l:["));
                drop(decoded_list);

                let net_list_512 = build_nested_list_bytes(MAX_NBT_DEPTH, true);
                let decoded_net_list =
                    from_network_bytes(&net_list_512).expect("512-deep network list must decode");
                drop(decoded_net_list);

                // MAX_NBT_DEPTH + 1 (513) nested lists must return MaxDepthExceeded without crashing
                let list_513 = build_nested_list_bytes(MAX_NBT_DEPTH + 1, false);
                assert!(matches!(
                    from_bytes(&list_513),
                    Err(NbtError::MaxDepthExceeded(MAX_NBT_DEPTH))
                ));

                // Exactly MAX_NBT_DEPTH (512) nested compounds must decode cleanly
                let comp_512 = build_nested_compound_bytes(MAX_NBT_DEPTH, false);
                let (_, decoded_comp) =
                    from_bytes(&comp_512).expect("512-deep compound must decode");
                let snbt_comp = decoded_comp.to_snbt();
                assert!(snbt_comp.starts_with("{c:{"));
                drop(decoded_comp);

                let net_comp_512 = build_nested_compound_bytes(MAX_NBT_DEPTH, true);
                let decoded_net_comp = from_network_bytes(&net_comp_512)
                    .expect("512-deep network compound must decode");
                drop(decoded_net_comp);

                // MAX_NBT_DEPTH + 1 (513) nested compounds must return MaxDepthExceeded cleanly
                let comp_513 = build_nested_compound_bytes(MAX_NBT_DEPTH + 1, false);
                assert!(matches!(
                    from_bytes(&comp_513),
                    Err(NbtError::MaxDepthExceeded(MAX_NBT_DEPTH))
                ));
            })
            .expect("spawn 2 MiB stack test thread");
        handle.join().expect("2 MiB stack test thread panicked");
    }

    #[test]
    fn snbt_depth_guard_prevents_stack_overflow() {
        let handle = std::thread::Builder::new()
            .name("snbt-depth-guard-test".into())
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                // Build a 2000-deep nested list iteratively
                let mut tag = NbtTag::List(Vec::new());
                for _ in 0..2000 {
                    tag = NbtTag::List(vec![tag]);
                }
                let formatted = tag.to_snbt();
                assert!(formatted.contains("\"...\""));

                // Tear down iteratively so Drop itself doesn't recurse 2000 frames
                while let NbtTag::List(mut items) = tag {
                    if let Some(inner) = items.pop() {
                        tag = inner;
                    } else {
                        break;
                    }
                }
            })
            .expect("spawn snbt guard thread");
        handle.join().expect("snbt depth guard thread panicked");
    }

    #[test]
    fn budget_rejects_oom_amplification_list_of_one_million_empty_compounds() {
        let count: i32 = 1_000_000;
        // Named NBT: root compound "" -> TAG_List "a" of 1_000_000 empty TAG_Compounds
        let mut named = Vec::with_capacity(16 + count as usize);
        named.extend_from_slice(&[10, 0, 0]); // root TAG_Compound ""
        named.extend_from_slice(&[9, 0, 1, b'a']); // TAG_List "a"
        named.push(10); // elem_id = TAG_Compound
        named.extend_from_slice(&count.to_be_bytes());
        named.resize(named.len() + count as usize, 0); // 1M TAG_End bytes
        named.push(0); // end root

        // Network NBT equivalent
        let mut network = Vec::with_capacity(14 + count as usize);
        network.push(10);
        network.extend_from_slice(&named[3..]);

        assert!(matches!(
            from_bytes_with_budget(&named, NbtBudget::network()),
            Err(NbtError::BudgetExceeded)
        ));
        assert!(matches!(
            from_network_bytes(&network),
            Err(NbtError::BudgetExceeded)
        ));
        assert!(matches!(
            from_network_bytes_with_budget(&network, NbtBudget::network()),
            Err(NbtError::BudgetExceeded)
        ));
    }

    #[test]
    fn budget_enforces_weighted_bytes_and_node_counts() {
        // Compound with 5 entries exceeds a 4-node budget
        let mut c = NbtCompound::new();
        for i in 0..5i32 {
            c.insert(format!("k{i}"), i);
        }
        let bytes = to_bytes("", &c).unwrap();
        assert!(matches!(
            from_bytes_with_budget(&bytes, NbtBudget::new(1024 * 1024, 4)),
            Err(NbtError::BudgetExceeded)
        ));

        // Succeeds when budget is sufficient and tracks remaining budget
        let mut cursor = std::io::Cursor::new(bytes.as_slice());
        let mut budget = NbtBudget::network();
        let start_bytes = budget.remaining_bytes();
        let start_nodes = budget.remaining_nodes();
        let (_, decoded) = read_named_tag_with_budget(&mut cursor, &mut budget).unwrap();
        assert_eq!(decoded, c);
        assert!(budget.remaining_bytes() < start_bytes);
        assert_eq!(start_nodes - budget.remaining_nodes(), 6); // root + 5 entries

        // ByteArray / IntArray / LongArray payload exceeding byte budget is rejected
        let mut arr_c = NbtCompound::new();
        arr_c.insert("b", vec![1i8; 10_000]);
        let arr_bytes = to_bytes("", &arr_c).unwrap();
        assert!(matches!(
            from_bytes_with_budget(&arr_bytes, NbtBudget::new(4096, 1000)),
            Err(NbtError::BudgetExceeded)
        ));

        let mut int_arr_c = NbtCompound::new();
        int_arr_c.insert("i", vec![1i32; 2_000]); // 8000 bytes
        let int_arr_bytes = to_bytes("", &int_arr_c).unwrap();
        assert!(matches!(
            from_bytes_with_budget(&int_arr_bytes, NbtBudget::new(4096, 1000)),
            Err(NbtError::BudgetExceeded)
        ));

        let mut long_arr_c = NbtCompound::new();
        long_arr_c.insert("l", vec![1i64; 1_000]); // 8000 bytes
        let long_arr_bytes = to_bytes("", &long_arr_c).unwrap();
        assert!(matches!(
            from_bytes_with_budget(&long_arr_bytes, NbtBudget::new(4096, 1000)),
            Err(NbtError::BudgetExceeded)
        ));

        // String payload exceeding byte budget is rejected
        let mut str_c = NbtCompound::new();
        str_c.insert("s", "x".repeat(2000));
        let str_bytes = to_bytes("", &str_c).unwrap();
        assert!(matches!(
            from_bytes_with_budget(&str_bytes, NbtBudget::new(512, 1000)),
            Err(NbtError::BudgetExceeded)
        ));
    }

    #[test]
    fn encode_modified_utf8_rejects_oversized_strings() {
        // Exact u16::MAX ASCII string encodes cleanly
        let exact_max = "a".repeat(u16::MAX as usize);
        let encoded = encode_modified_utf8(&exact_max).unwrap();
        assert_eq!(encoded.len(), u16::MAX as usize);

        // s.len() > u16::MAX is rejected upfront before allocating
        let oversized = "a".repeat(u16::MAX as usize + 1);
        assert!(matches!(
            encode_modified_utf8(&oversized),
            Err(NbtError::StringTooLong(len)) if len == u16::MAX as usize + 1
        ));

        // s.len() <= u16::MAX that expands past u16::MAX via Modified UTF-8 NUL encoding is also rejected
        let nul_expanded = "\0".repeat(32_768);
        assert!(matches!(
            encode_modified_utf8(&nul_expanded),
            Err(NbtError::StringTooLong(65_536))
        ));
    }

    #[test]
    fn large_byte_array_and_ascii_fast_path_round_trip() {
        let big: Vec<i8> = (0..18_000).map(|i| ((i * 73) as u8) as i8).collect();
        let mut root = NbtCompound::new();
        root.insert("ascii_key", "pure ASCII payload without NUL");
        root.insert("unicode_key", "§aColor \0 and 😀");
        root.insert("blocks", big.clone());

        let bytes = to_bytes("ChunkRoot", &root).unwrap();
        let (name, decoded) = from_bytes(&bytes).unwrap();
        assert_eq!(name, "ChunkRoot");
        assert_eq!(decoded.get_byte_array("blocks"), Some(big.as_slice()));
        assert_eq!(
            decoded.get_str("ascii_key"),
            Some("pure ASCII payload without NUL")
        );
        assert_eq!(decoded.get_str("unicode_key"), Some("§aColor \0 and 😀"));

        let net_bytes = to_network_bytes(&root).unwrap();
        let net_decoded = from_network_bytes(&net_bytes).unwrap();
        assert_eq!(net_decoded, root);
    }
}
