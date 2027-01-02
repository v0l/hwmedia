#![cfg(target_os = "linux")]

#[path = "support/streams.rs"]
mod streams;

use sha2::{Digest, Sha256};

use hwmedia::VaapiBackend;
use hwmedia::{
    Backend, ChromaFormat, Chunk, Codec, Direction, ErrorKind, Event, FrameData, Media,
    OutputPreference, PixelFormat, SubmitError, VideoDecoderConfig, VideoFrame,
};

const W: u32 = 320;
const H: u32 = 240;

// Reference hashes are SHA-256 of each frame's canonical planes, generated from
// ffmpeg's software decode, one per frame, for example:
//   ffmpeg -i fixtures/hevc_main12.h265 -pix_fmt yuv420p12le -f rawvideo - |
//     split -b 230400 --filter=sha256sum -
// Canonical planes are luma, then U and V deinterleaved for semiplanar output
// or the U and V planes as stored for planar 4:4:4 output, with rows packed
// at the frame width. The pix_fmt matches the case output format.

struct Case {
    name: &'static str,
    codec: Codec,
    stream: &'static [u8],
    reference: &'static [&'static str],
    output: PixelFormat,
    profile: u32,
    bit_depth: u8,
    chroma: ChromaFormat,
    layout: Layout,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Layout {
    Semiplanar,
    Planar444,
}

macro_rules! case {
    ($name:expr, $codec:expr, $stream:expr, $reference:expr, $output:expr, $profile:expr, $depth:expr, $chroma:expr, $layout:expr) => {
        Case {
            name: $name,
            codec: $codec,
            stream: $stream,
            reference: $reference,
            output: $output,
            profile: $profile,
            bit_depth: $depth,
            chroma: $chroma,
            layout: $layout,
        }
    };
}

fn cases() -> Vec<Case> {
    vec![
        case!(
            "hevc_main12",
            Codec::Hevc,
            include_bytes!("fixtures/hevc_main12.h265"),
            &[
                "bf20d6402a95c51225eada8db9552250f7a249d4eeb512f321e15f6bba4f60bf",
                "2efaa9f0e10980d0ce032ae87e8115abbf0a429a0ae55dff5818dbc367ddbcd7",
                "16d04b5af509bfae75dbdede6aef9dba594084b0bfc7277a22d20118a98d8d48",
                "524b2bf5b44d1bc4db0ecc5e76f4d03622c61ec9ce73c16e3f38a623ed8cc947",
                "4d58ed12eabac1a43a0c3a3f78e67f79d205022becd0ddf05c2aa91a7e5d4e39",
                "28eaf68a231a34812277d731f3d1095eb9cd2f5530a515aca17e1744eac4c566",
                "7fc496723481d4ebb46e0637c0b29f404510e2730bb1473cbc0375fab9d56188",
                "9725be46e59b33af9f77dc48f6ae114e4bda11615e6c93b9f1f9be87d725e27a",
                "c2c57c74a75b52b6e191f6c1d8328fa69a161f4650d89e87941d788377edf534",
                "bb80dd1ff9192220c82ccf46d80de74933671b793ac1f9fe7e82e62927b27f84"
            ],
            PixelFormat::P012,
            4,
            12,
            ChromaFormat::Yuv420,
            Layout::Semiplanar
        ),
        case!(
            "hevc_422_10",
            Codec::Hevc,
            include_bytes!("fixtures/hevc_422_10.h265"),
            &[
                "af51e4a18aa7d4e8b1cd5e93382e9316602914fa099be243a40ed4ee3da4ef77",
                "3113a2156e86a0a21d10fedac924f6080cb13de815325e2626347df3c131d727",
                "1990c09b05a9c4fc5d8a557f354583530a0391bc6088d2bf4cc79bcb67d4cace",
                "76fee42ae1616a4de0c168e80c96cc9a917dbee974ae175aabc00785756e3f2e",
                "3225181fec3e1bceeb4d9ac846b0fc4133d31b07493376c389d693d0e87847fb",
                "0c3a332094cfe81ab33c2453c7fa4c89ffb9bd99f32ba78d298639c8cd51759f",
                "1f7fb8e61eb3fdb97e96076335424b5cb336cb179cc5548b4b40b0b9fc51fb33",
                "5d226866f8382177adfa7680a2a94842d030db3369c168e186ed2f5e4fa593ba",
                "515a5c0cf6584b38a77fc1c5c62a9e05676f4db70669b11d4ebc50cbcf26dc9b",
                "4992018c9ca11bb1d88ea0813a428f5440da3f040857b8041f200a74360ece77"
            ],
            PixelFormat::P210,
            4,
            10,
            ChromaFormat::Yuv422,
            Layout::Semiplanar
        ),
        case!(
            "hevc_422_12",
            Codec::Hevc,
            include_bytes!("fixtures/hevc_422_12.h265"),
            &[
                "0ff7abf8e250c9a5d33be34ba942dc334963ad0874fbec19919c5bd413b52608",
                "72c2ec1b06934a947643707325328a42675b709871bdcdcc8102e7e561188e4e",
                "11577c0548122d537236b75e6785c9accc2b1615636424af8e57a796b069ca88",
                "7446ee1c9121b9db50f9c0d763d0e3dd04e256fade1e969235b84c6bf4d1bb51",
                "1913d9b064d7fd2610b38bba56d2d22537b8d714258e84b99f6ee3441a58f243",
                "8704845d31844b8fe08baea6cf49c1bc31a2e21aaab80df2210ec66047fce22c",
                "4285b4c31fc671c6605a550158edf9233812c3ee1ad10545d0b07342f791540f",
                "6f4cfec67352e95b7c594e67561086e94f741528347e30ebfdc7bdd1313844be",
                "a11feca906b6742e8b1cf4d034b1684305e0291563fe79d704c323a7e3e41bd4",
                "bbe72dcff1b5c9ca1661cbf87e58ecc530e7c454f27a056bd21feb7bc7d2783a"
            ],
            PixelFormat::P216,
            4,
            12,
            ChromaFormat::Yuv422,
            Layout::Semiplanar
        ),
        case!(
            "hevc_444_8",
            Codec::Hevc,
            include_bytes!("fixtures/hevc_444_8.h265"),
            &[
                "313027d3755b696f54ee84d10676719f2c5dceeee9ea6279008ee238b906217c",
                "3e50f0f2aa798c209925d383462ee44014881c78e1607032c274122473fbc79c",
                "c6af3f87f68348d199823abbe5a2e863376cb6a793230b25c74ad75a8b97f63b",
                "0ccf5789ba6f6a8c4d4a481aae9e5afe9fc0e6d5696079b1d30e3074c2464ff4",
                "74d0abded20a90d7ff92e269aec1c2b6ee0a68bb60ed760950517980ba7f2c05",
                "f2cb734ba867dcde53157e70048ba4143eaed51c60e8565f7dcc9f8ed2e36589",
                "811a695c5f2c0321d67c3aef733b73bf9ccd5d9623db89fb76aa23bb9e24fe53",
                "83b88a94b39e9f90382eb5e9f46f27505f86bea1a0f5f052584ad780e7662423",
                "2d1fae24ecf9a588dd1f1dc9362bf43dab14fe9821719b7a691e5de7ae2de27c",
                "7bd4cf33887dd237fb6ba3d7eaf1d7b5772102479942c75ffed020c83dc83f0b"
            ],
            PixelFormat::I444,
            4,
            8,
            ChromaFormat::Yuv444,
            Layout::Planar444
        ),
        case!(
            "hevc_444_10",
            Codec::Hevc,
            include_bytes!("fixtures/hevc_444_10.h265"),
            &[
                "88f600e5a91226158fa19877547231fce505347aed67089275e93dfa5d9331c4",
                "3ff390c00c77b5ecd85cea35af9bd154c115b5a18969118cab1ca1f5334db166",
                "0aec82e5a1aef1b70549051415735e2195235059c4edfd12cd656399aa315bf0",
                "39a3d2d77fb033cee1bd51b91032a6cf9e07b7089d90eb8c8bf88d3724ddd6e7",
                "f80055805e98a62414e3127526528e636c3d07855e14bbb24540b52bdd2bff0f",
                "de383427ce72bdb95d6088cf5921c0e20f1a80c1ab5b3cffb712f8c86ee7e7d7",
                "302e663d3b47dcc31b64968d932b700ecf59a4fbc7713c8cc9b6df4fcb24f9cb",
                "84d0c8da5849c383273c6ed9f4d7e93841da94f5a6c9df9a27d1fe49eb138d7c",
                "d1fa1b799e4c2f7eb17c183945ee1bedd543eaba59d75d7542decfae7f7a905c",
                "d4b58697fabfc771264a4bccbae6c82b940dc3a6242dc3aeaa760e1df4167584"
            ],
            PixelFormat::I444P16,
            4,
            10,
            ChromaFormat::Yuv444,
            Layout::Planar444
        ),
        case!(
            "hevc_444_12",
            Codec::Hevc,
            include_bytes!("fixtures/hevc_444_12.h265"),
            &[
                "5c32df83e756d33936df62baf77045dfcab42cdb6a9471e809e235a8e657c188",
                "ed3fe016f344c8b11d5ac0ab03e0f973452cc0c107f39b8556a69b40e55c642a",
                "048a3af19b5b3618bebd231347df2543dbc6c86430193847c9fa2193fa7e8b9c",
                "052622f41b08ada3a12994ca3968a812f3d7aec810ad24833aaed62490c2ebe4",
                "89281c79df0a9a983a43a86225e40a53eb2d6d25a9884e9b7736206eeb1e0aec",
                "171eafd9452a8452a6526fd6c7c4d90067d66387748be98fa9554ca034f83eed",
                "7f90840caa9778bd5b71c32ec3f815a9ce34e3d18c6c887968f37f6af802f72f",
                "8ef73fbc81bd5926872d10fc45fcd9301df9bf4887c7e301c83107dc7824e9d0",
                "03c8e83cde6649237f1d57cce82ce80a32f3f1d1fad4b7c69f5777862239318e",
                "a2517f2bc2f781f87a3cfe533e33acd7a698596e9b53bc8fac240cc6a29bd286"
            ],
            PixelFormat::I444P12,
            4,
            12,
            ChromaFormat::Yuv444,
            Layout::Planar444
        ),
        case!(
            "vp9_1",
            Codec::Vp9,
            include_bytes!("fixtures/vp9_1.ivf"),
            &[
                "6b13efea8f216c7059f310d11fab40da0130fe75816a6c0c71190c54da5a2b14",
                "ab2933365f81349cfb5a82a2c47f024ce8fd6360000e4ac0ae280d7a9e7cf92a",
                "1837e37ba1812290f57da2b1307f3fc52087f658bc20e9a50b1e99e6ab6edf55",
                "8e8a074804380b4f8f971e06b004b7cfa5663cf53749f256242bcd27965bd51b",
                "7b92f1e8c3593ccc945528e8ad7c362252f2746ab6787ba84a3860760d984c57",
                "9d19ed8566b7dac4a7980aa0919e891660821e2ac44e21e0e36e0d8373dad9b2",
                "f705b5a1aa88179615c128db47b32ba83033019eff4ca084efe626dae590279a",
                "98a55c81694d9bf04a0d399f34371762f3c1ba998d9b30d452031a437084e364",
                "f43117dc56e1e3726717634790d0683b7b5da57ee7664619303fb7d2bc8c0d7f",
                "afc6cc9b0d89e49579747dbd1b1920f36cd815b483660c0ce4fa7f44d1ecd6d3"
            ],
            PixelFormat::Nv16,
            1,
            8,
            ChromaFormat::Yuv422,
            Layout::Semiplanar
        ),
        case!(
            "vp9_1_444",
            Codec::Vp9,
            include_bytes!("fixtures/vp9_1_444.ivf"),
            &[
                "2c891deaaab5de557ab04479953f46b74f4fdb6faec7753061d2f5b9827c3d5e",
                "58b780531e37d3dd0ef451795f8da195593c7e014ecf5292fb9a7a871535db96",
                "5e0a95f43f4ba3561cd4b0d29bc849eaabdf99f84989ae992999ee1cf1c35012",
                "2d33efb8615e6e22d47c0f20d61f17b79dbc859d96aef87aa8abf326884a7d3c",
                "54ab13d22b9aabeaf980f6002c3c1a3d9b7c9005de825afb89f2b7ea9d35a04a",
                "307852d12b390e3a5fb3ac1fc2182f965051374e091de018ea0e90167e927fad",
                "d1981a3c69849f026b1a98d64ac4ec118c9a4a40692b1e102077306073ce2ab5",
                "9789cd9df56a4ba5a6fc6c5b751df75dd14763712205cc9b5905ef7161e23377",
                "db5c4984878d52e2e35e95ce3d3dcf771308a613e5c988c3c588e8954d514f6e",
                "4bacc33e29d494a1558e29fc476eec4060d1a5f9ac730c130d1a1aa810354f66"
            ],
            PixelFormat::I444,
            1,
            8,
            ChromaFormat::Yuv444,
            Layout::Planar444
        ),
        case!(
            "vp9_2_10",
            Codec::Vp9,
            include_bytes!("fixtures/vp9_2_10.ivf"),
            &[
                "f8356f75d62d814029be2996de5e817cb6fcc04ed2fab057bba88a079035932a",
                "dca2b291d98821f292f7ba2a0226bcd9a5ff90ed4b8b2eb802bdb2c5ca8b1a45",
                "be111e9d134873128ec0472510a28ec7988a5346251929c31a3ad5af8c0b1878",
                "c0496d27c236a21fe533dff1711710fff068570d33d107224ca39182c630cc86",
                "b442d8c48a8b777e20509376d888c2ffe619ecdd1a406b21f92765699f9880f8",
                "fcb9dde210d7f66085907682c40a653bb4abc24a2b9baa1ea73fba82e30a1015",
                "c40b5494450b21417dffa69793e5a8aca5ac68493fe530e2fa3d8a48a46a13ea",
                "b49574807e106e92805d363afe986e2f1b278399039dce8d8244155d3a134ebc",
                "3553eb2af84a8317fa9dd6bf0278ac35690ffd6f555b5eef08e85f21b9e4a9d3",
                "b8fe6a7eb8659ccf6529e0ea477fa2f1e3f66b28ede6d9559fe8380e629e3769"
            ],
            PixelFormat::P010,
            2,
            10,
            ChromaFormat::Yuv420,
            Layout::Semiplanar
        ),
        case!(
            "vp9_2_12",
            Codec::Vp9,
            include_bytes!("fixtures/vp9_2_12.ivf"),
            &[
                "c2ea4a892d8219e21bde856b647372c4809ff7ab1d87765e8e5f22031e5934cc",
                "de0a97a0c95e6a29c6d9e6af9d963ec975db688fe1a92d68dc89f71c52777e1a",
                "7d5907f477aeb7e7b58fdee45ef4153ccdb880d5bb7a4db8dbf3001a846a3bd0",
                "3fa5daa1097289e30d9fd2571ad90cdf695ff9f80dc08861464e90ca662405c4",
                "030565b5f9cf848ac982a61fa642a6ff20acaba9217b291d960a7b4c68dae3a6",
                "e14528ad857b6f3c4f525ee26b3436a0c048e1cd092a337da3e91baab7d92399",
                "b34414f363d98f5c4ffdc798ee6d91396b61e0915db0d3a4c1b5e7e293fcb04f",
                "99ff69d1de6610869ea36ba4ce63c1aa8faf4270682dfc482843b80d8cbf2e03",
                "753e962767936e8f6d6ac9f41b38682a3959c8d2a09a34a65e41373ef3f2b171",
                "152fca585d2d5c76953b24d3569dc3b20b8a5525f779f88fae724d8f4bcb7cd9"
            ],
            PixelFormat::P012,
            2,
            12,
            ChromaFormat::Yuv420,
            Layout::Semiplanar
        ),
        case!(
            "vp9_3",
            Codec::Vp9,
            include_bytes!("fixtures/vp9_3.ivf"),
            &[
                "d7e334293a0800770bd1f7d92600d4bda0781c1a9706d177e39b41df53552d66",
                "2de0c410362ab13a518ca208f2b73088af22c6460afab3d87da23ebb911715ee",
                "fb9d1c1d6e8a9e73b6fa0274bfee1c8cdfd11df5e2581ce506806a45aae45cc6",
                "ba5ebb18ff7f7d83b515db07a873074bc104f22c1d956104224cc18b5dc97e0a",
                "b51a459aa13ada41464b357e0b71aa68ba05cfd13cbbbcf839e9aa66d2af3c55",
                "4b8c930f2398af471734d4ccc3ed2190a99bc0545dc6ce06e6f2421b806e909b",
                "3ddb91435d0a471ef2b91544e0722031c2b0e5401cbbef0df3ca0b87c8232585",
                "fd8bac4556419e60fdbd3ee232136134f4dadfb2433f96b0dd165e939bda35d8",
                "5a7e25851f352364d026a6d904472a585baaf3cd500f79778913c56830837026",
                "b17c2cb4deccf9217ea5f936a2b1c85cf14e9e375d5f77a448236e0620ab86cc"
            ],
            PixelFormat::I444P16,
            3,
            10,
            ChromaFormat::Yuv444,
            Layout::Planar444
        ),
        case!(
            "vp9_3_12",
            Codec::Vp9,
            include_bytes!("fixtures/vp9_3_12.ivf"),
            &[
                "ff0dea1e0c3b72145f61080e1115417d645fff5d1134c2f0e5054b593f4543cf",
                "54290dbe442f07974d4f14d18fcd87d582175d7839c67470fb1819a9ccb3584d",
                "90acccdc3f44e4ef24d623b60410de2acc9cfb62e9d5accaa7d8e372274c3e5d",
                "d67bdac5caf297d45fa0e27d84b22d87ccf36b6d092b6c031871bd8bea9c4f09",
                "4449103ece1a01bb5b102507df522e7504047209117c3b6086adbd0791cf4339",
                "c52fe72bf7bbaea44810ed279d8dc451b17ecd11e30725a082458449780981b3",
                "7680f25f7d76b7901ecdaee21e5e711f6400b5ccacf603b8da6223deff91cca8",
                "7df83f81a80ee0bd6af4e632d92e220cfbe51772fa7d4c598d7fcda559360124",
                "cd795afcb341af23c88632ca5dfac8848487a3ccd940bbddb729971732c1c6f9",
                "fe4e2c9b56156b407b9deda6654a3a09a1d7d557c4fcb77d1918cdda71f6bb6a"
            ],
            PixelFormat::I444P12,
            3,
            12,
            ChromaFormat::Yuv444,
            Layout::Planar444
        ),
        case!(
            "av1_high_8",
            Codec::Av1,
            include_bytes!("fixtures/av1_high_8.ivf"),
            &[
                "65e8a820fd6f2322c6cd1538e85aaa9ca3c84e52b6eed6e3393f63a4a703f9c5",
                "2341e16005b167573a8350d5d8ad68f8a4f28f4830d8e59b3311c72e2838bf97",
                "5b62bdfeb49aab00f624094560125cc4da009f8af92231f710002c6fae6f0884",
                "d6cc3c8a63885a1fffdb21b4d8d2ccf6eb42aff3d3e77607207e641ca509389d",
                "b48d8287b820da4bd60eb27ba0358a857c3f7040561946116e447b8dca1107a1",
                "2ab9dcae365d2303850ca609fd1863122c866da2cb07ba485be63ed355250a1e",
                "76cf47adef33408812d576671c728097207f77f535f35dde018616d4a20eb1d8",
                "4eb94e6a4b42fd3f3483128fa06ddec427071ed9564df2df6784948afc7151a5",
                "6e8da91d94dce79f03d3aa2ef339095fa4b737bfe2ac25ba2a619d81f2ba6ca7",
                "f761abf6ba404141738446daf07282403345e78f94e3df96ab75f84828f11cc6"
            ],
            PixelFormat::I444,
            1,
            8,
            ChromaFormat::Yuv444,
            Layout::Planar444
        ),
        case!(
            "av1_high_10",
            Codec::Av1,
            include_bytes!("fixtures/av1_high_10.ivf"),
            &[
                "e8407e9b48543762c54ee0d4965f7b9f0a8e49774ed54329de55feef239169ac",
                "395fd046d3ce041427cccbebee25abac753770b278288565b78dfdbe1f463b3c",
                "1db311752f21cb381942036ee91c39994982a6fef5e2bb8cac121b4383e8c49b",
                "fd5a08f963f01129b7216ba0cebfd90432f421262a1cd1df5002bfa7691807ac",
                "c1336a9ed91f7740cfb5016f1c215b53f6dbf2775b77d66d39f3a39c115039cc",
                "0621afa32eea476067741f8ea05bcb3f14abc008f8e20d250b0043802ff25535",
                "f78bd87afe9fd5f3ac31b1ad58484636784aec3ecf212a07822f1a85e53b2fa4",
                "dba23c21a2f01317bd82679c34a12cdbad65c8cb4c61ad7e1e2474e3017245df",
                "aac0c16c9edaf34da8da54d5a9ce60dcb563a01ad05c54528f8d31fe5f984707",
                "6a7809b6f59833a09214b326472190e3a6d70ae05d59583514c4346a4c0fb422"
            ],
            PixelFormat::I444P16,
            1,
            10,
            ChromaFormat::Yuv444,
            Layout::Planar444
        ),
    ]
}

fn backend() -> Option<VaapiBackend> {
    if std::env::var_os("HWMEDIA_VAAPI_TESTS").is_none() {
        eprintln!("skipped: set HWMEDIA_VAAPI_TESTS=1 on a machine with a VA-API device");
        return None;
    }
    Some(VaapiBackend::probe())
}

fn chunks(case: &Case) -> Vec<Chunk> {
    match case.codec {
        Codec::Hevc => streams::hevc_units(case.stream, 100_000),
        Codec::Vp9 | Codec::Av1 => streams::ivf_units(case.stream),
        _ => unreachable!(),
    }
}

fn decode(b: &VaapiBackend, case: &Case) -> Result<Vec<VideoFrame>, hwmedia::Error> {
    let config = VideoDecoderConfig {
        codec: case.codec.clone(),
        width: W,
        height: H,
        profile: Some(case.profile),
        bit_depth: case.bit_depth,
        chroma: case.chroma,
        output: OutputPreference::Cpu(case.output),
        ..Default::default()
    };
    decode_chunks(b, config, chunks(case))
}

fn decode_chunks(
    b: &VaapiBackend,
    config: VideoDecoderConfig,
    chunks: Vec<Chunk>,
) -> Result<Vec<VideoFrame>, hwmedia::Error> {
    let mut dec = b.open_video_decoder(config)?;
    let mut frames = Vec::new();
    let mut drain = |dec: &mut Box<hwmedia::VideoDecoder>| -> Result<(), hwmedia::Error> {
        while let Some(e) = dec.poll() {
            match e {
                Event::Output(f) => frames.push(f),
                Event::Error(e) => return Err(e),
                _ => {}
            }
        }
        Ok(())
    };
    for mut chunk in chunks {
        loop {
            match dec.submit(chunk) {
                Ok(()) => break,
                Err(SubmitError::Full(back)) => {
                    chunk = back;
                    drain(&mut dec)?;
                }
                Err(SubmitError::Failed(e, _)) => return Err(e),
            }
        }
        drain(&mut dec)?;
    }
    let id = dec.flush()?;
    loop {
        match dec.poll() {
            Some(Event::Output(f)) => frames.push(f),
            Some(Event::Flushed(got)) if got == id => break,
            Some(Event::Error(e)) => return Err(e),
            Some(_) => {}
            None => std::thread::sleep(std::time::Duration::from_millis(1)),
        }
    }
    Ok(frames)
}

fn bytes_per_sample(format: PixelFormat) -> usize {
    match format {
        PixelFormat::P010
        | PixelFormat::P210
        | PixelFormat::P012
        | PixelFormat::P216
        | PixelFormat::I444P16
        | PixelFormat::I444P12 => 2,
        _ => 1,
    }
}

fn chroma_size(case: &Case) -> (usize, usize) {
    match case.chroma {
        ChromaFormat::Yuv420 => ((W / 2) as usize, (H / 2) as usize),
        ChromaFormat::Yuv422 => ((W / 2) as usize, H as usize),
        ChromaFormat::Yuv444 => (W as usize, H as usize),
        ChromaFormat::Mono => (0, 0),
    }
}

fn frame_size(case: &Case) -> usize {
    let bps = bytes_per_sample(case.output);
    match case.layout {
        Layout::Semiplanar => {
            let (cw, ch) = chroma_size(case);
            (W as usize * H as usize + cw * ch * 2) * bps
        }
        Layout::Planar444 => (W as usize * H as usize * 3) * bps,
    }
}

fn canonical_bytes(case: &Case, data: &[u8], bps: usize) -> Vec<u8> {
    if case.layout == Layout::Planar444 {
        return data.to_vec();
    }
    let (luma, chroma) = data.split_at(W as usize * H as usize * bps);
    let mut out = luma.to_vec();
    for which in 0..2 {
        for pair in chroma.chunks_exact(2 * bps) {
            out.extend_from_slice(&pair[which * bps..][..bps]);
        }
    }
    out
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn check_frame(case: &Case, frame: &VideoFrame, want_hash: &str) {
    let FrameData::Cpu { format, planes } = &frame.data else {
        panic!("{}: cpu frame expected", case.name);
    };
    assert_eq!(*format, case.output, "{}: wrong pixel format", case.name);
    let bps = bytes_per_sample(case.output);
    assert_eq!(planes.len(), 1, "{}: planes", case.name);
    assert_eq!(planes[0].stride, W as usize * bps, "{}: stride", case.name);
    assert_eq!(
        planes[0].data.len(),
        frame_size(case),
        "{}: frame size",
        case.name
    );
    let mut samples = canonical_bytes(case, &planes[0].data, bps);
    if bps == 2 {
        for pair in samples.as_chunks_mut::<2>().0 {
            *pair = (u16::from_le_bytes(*pair) >> (16 - case.bit_depth)).to_le_bytes();
        }
    }
    let mut hasher = Sha256::new();
    hasher.update(&samples);
    let got = hex(&hasher.finalize());
    assert_eq!(got, want_hash, "{}: frame hash mismatch", case.name);
}

#[test]
fn vp9_422_streams_are_refused_as_unsupported() {
    let Some(b) = backend() else { return };
    let streams: [(&str, &[u8]); 3] = [
        ("8 bit", include_bytes!("fixtures/vp9_1.ivf")),
        ("10 bit", include_bytes!("fixtures/vp9_3_422_10.ivf")),
        ("12 bit", include_bytes!("fixtures/vp9_3_422_12.ivf")),
    ];
    for (name, stream) in streams {
        let config = VideoDecoderConfig {
            codec: Codec::Vp9,
            width: W,
            height: H,
            ..Default::default()
        };
        let error = decode_chunks(&b, config, streams::ivf_units(stream))
            .map(|frames| frames.len())
            .expect_err(name);
        assert_eq!(error.kind, ErrorKind::Unsupported, "{name}: {error}");
    }
}

#[test]
fn deep_and_wide_formats_match_the_ffmpeg_decode() {
    let Some(b) = backend() else { return };
    for case in cases() {
        let caps = b.capabilities();
        let entries = caps.find(Media::Video, Direction::Decode, &case.codec);
        let advertised = entries.iter().any(|e| {
            e.bit_depths.contains(&case.bit_depth) && e.chroma_formats.contains(&case.chroma)
        });
        let frames = match decode(&b, &case) {
            Ok(frames) => frames,
            Err(e) => {
                assert_eq!(
                    e.kind,
                    ErrorKind::Unsupported,
                    "{}: open failed with {e}",
                    case.name
                );
                eprintln!("{}: unsupported by the driver: {}", case.name, e.message);
                continue;
            }
        };
        assert_eq!(frames.len(), 10, "{}: frame count", case.name);
        assert_eq!(case.reference.len(), 10, "{}: reference hashes", case.name);
        for (n, frame) in frames.iter().enumerate() {
            check_frame(&case, frame, case.reference[n]);
        }
        assert!(
            advertised,
            "{}: decoded but capability table does not advertise {} bit {:?}",
            case.name, case.bit_depth, case.chroma
        );
    }
}
