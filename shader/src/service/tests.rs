use super::api::ShaderService;
use super::error::{AsyncLookup, ServiceCounts, ServiceError, ServicePaths};
use crate::identity::{self, UseMask};
use crate::types::{Answers, HostCaps, InputId, ShaderRequest, Stage, SubgroupSizes, CONTROL_BYTES};
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

fn caps() -> HostCaps {
        HostCaps {
            float64: true,
            storage_align: 0,
            subgroup: SubgroupSizes { vertex: 32, fragment: 32, compute: 32 },
            gather_bits: 0,
        }
    }

    fn program() -> (Vec<u8>, Vec<u8>) {
        let mut control = vec![0u8; CONTROL_BYTES];
        control[0x700..0x704].copy_from_slice(&0x40u32.to_le_bytes());
        control[0x704..0x708].copy_from_slice(&0x40u32.to_le_bytes());
        (control, vec![0u8; 0x40])
    }

    fn scratch(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("shader-edge-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path
    }

    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        let path = dir.join(name);
        fs::write(&path, body).unwrap();
        let mut permissions = fs::metadata(&path).unwrap().permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(&path, permissions).unwrap();
        path
    }

    fn ok_translator(dir: &Path) -> PathBuf {
        script(
            dir,
            "totk_xlate",
            r#"#!/usr/bin/env python3
import json, sys, pathlib, struct
req = json.loads(sys.stdin.readline())
key = req["job"]["key"]
out = pathlib.Path(req["out"])
out.mkdir(parents=True, exist_ok=True)
words = (0x07230203, 0x00010000, 0, 1, 0)
(out / f"{key}.spv").write_bytes(struct.pack("<5I", *words))
(out / f"{key}.res.json").write_text('{"stage":"vs","cbufs":[],"sbufs":[],"textures":[],"images":[]}', encoding="utf-8")
sys.stdout.write("ok translated\n")
sys.stdout.flush()
"#,
        )
    }

    fn open_at(dir: &Path, translator: PathBuf) -> ShaderService {
        let mut service = ShaderService::open(ServicePaths {
            translator,
            cache_dir: dir.join("cache"),
            identity: Some("11".repeat(32)),
        });
        service.set_host(caps());
        service.set_geometry_host(32);
        service.set_matrix_host(0);
        service
    }

    #[test]
    fn host_setters_stick_and_zero_matrix_stays_set() {
        let mut service = ShaderService::new();
        assert_eq!(service.host(), None);
        service.set_host(caps());
        service.set_geometry_host(32);
        service.set_matrix_host(0);
        assert_eq!(service.host(), Some(caps()));
        assert_eq!(service.geometry_subgroup(), Some(32));
        assert_eq!(service.matrix_max_shared(), Some(0));
        assert_eq!(service.counts(), ServiceCounts::default());
    }

    #[test]
    fn translation_requires_host_then_a_full_control_section() {
        let mut service = ShaderService::new();
        let answers = Answers::default();
        let short = [0u8; 4];
        let short_request = ShaderRequest { stage: Stage::Fragment, control: &short, code: &[], c1: &[], answers: &answers };
        assert_eq!(service.get(&short_request), Err(ServiceError::HostUnset));
        service.set_host(caps());
        assert_eq!(service.get(&short_request), Err(ServiceError::BadControl));
    }

    #[test]
    fn load_by_input_id_is_absence_until_a_shader_is_stored() {
        let mut service = ShaderService::new();
        let id = InputId::from([7u8; 32]);
        assert_eq!(service.load_input(id, false), Ok(None));
        assert_eq!(service.load_input(id, true), Err(ServiceError::HostUnset));
        service.set_host(caps());
        assert_eq!(service.load_input(id, true), Ok(None));
    }

    #[test]
    fn translation_rekeys_from_the_use_mask_and_a_second_get_is_cached() {
        let dir = scratch("round");
        let translator = ok_translator(&dir);
        let mut service = open_at(&dir, translator);
        let (control, code) = program();
        let answers = Answers::default();
        let request = ShaderRequest { stage: Stage::Vertex, control: &control, code: &code, c1: &[], answers: &answers };
        let shader = service.get(&request).unwrap();
        let hash = identity::code_hash(Stage::Vertex as u32, &control, &code, &[], None);
        let input = identity::input_id(&hash, &identity::mask_answers(&answers, &UseMask::default()));
        let key = identity::cache_key(&[0x11; 32], &input);
        assert_eq!(shader.input_id, input);
        assert_eq!(shader.cache_key, key);
        assert_eq!(shader.stage, Stage::Vertex);
        assert_eq!(service.counts().translated, 1);
        assert_eq!(service.counts().keys, 1);
        assert!(!dir.join("cache").join(format!("{}.spv", identity::hex_encode(identity::provisional_key(&[0x11; 32], &hash, &answers).as_bytes()))).exists());
        assert!(dir.join("cache").join(format!("{}.spv", identity::hex_encode(key.as_bytes()))).exists());
        assert!(dir.join("cache").join(format!("{}.use", identity::hex_encode(&identity::use_name(&[0x11; 32], &hash)))).exists());
        let stored = fs::read(dir.join("cache").join("in").join(format!("{}.in", identity::hex_encode(input.as_bytes())))).unwrap();
        assert_eq!(&stored[..4], &identity::IN_MAGIC.to_le_bytes());
        assert_eq!(service.get(&request).unwrap().cache_key, key);
        assert_eq!(service.counts().translated, 1);

        drop(service);
        let mut again = open_at(&dir, ok_translator(&dir));
        let loaded = again.load_input(input, false).unwrap().unwrap();
        assert_eq!(loaded.cache_key, key);
        assert_eq!(loaded.input_id, input);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_rejected_program_is_not_sent_twice() {
        let dir = scratch("reject");
        let log = dir.join("calls");
        let translator = script(
            &dir,
            "reject",
            &format!(
                "#!/usr/bin/env python3\nimport sys\nopen({:?}, 'a').write('x\\n')\nsys.stdin.readline()\nsys.stdout.write('no broken\\n')\nsys.stdout.flush()\n",
                log
            ),
        );
        let mut service = open_at(&dir, translator);
        let (control, code) = program();
        let answers = Answers::default();
        let request = ShaderRequest { stage: Stage::Vertex, control: &control, code: &code, c1: &[], answers: &answers };
        assert_eq!(service.get(&request), Err(ServiceError::TranslationFailed("no broken".into())));
        assert_eq!(service.get(&request), Err(ServiceError::TranslationFailed("cached failure".into())));
        assert_eq!(fs::read_to_string(&log).unwrap(), "x\n");
        assert_eq!(service.counts().failures, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn await_finishes_a_background_translation() {
        let dir = scratch("async");
        let mut service = open_at(&dir, ok_translator(&dir));
        let (control, code) = program();
        let answers = Answers::default();
        let request = ShaderRequest { stage: Stage::Vertex, control: &control, code: &code, c1: &[], answers: &answers };
        assert!(matches!(service.get_async(&request), Ok(AsyncLookup::Pending)));
        let shader = service.await_shader(&request).unwrap();
        assert_eq!(shader.stage, Stage::Vertex);
        assert_eq!(service.counts().async_done, 1);
        assert!(matches!(service.get_async(&request), Ok(AsyncLookup::Ready(_))));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ampere_control_is_not_a_translator_request() {
        let mut service = ShaderService::new();
        service.set_host(caps());
        let (mut control, code) = program();
        control[..4].copy_from_slice(&0x9876_1234u32.to_le_bytes());
        control[4..8].copy_from_slice(&0xc9u32.to_le_bytes());
        let answers = Answers::default();
        let request = ShaderRequest { stage: Stage::Vertex, control: &control, code: &code, c1: &[], answers: &answers };
        assert_eq!(service.get(&request), Err(ServiceError::AmpereNotLowered));
    }

