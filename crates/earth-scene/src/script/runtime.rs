//! Earth's three native script hosts use one compiler and declarative bounds.
//! Earth keeps binding registration, current authorization and typed effects.
use rhai::{AST, Engine};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::{NonZeroU32, NonZeroU64},
};
use veoveo_rhai::{
    Callable, DynamicDispatch, Effect, Function, ImportMode, Interface, Limits, ModuleInterfaces,
    Phase, ProfileError,
};
pub use veoveo_rhai::{Diagnostic, DiagnosticStage, EntryPoint, Profile};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Host {
    SceneEdit,
    Camera,
    Flight,
}
const DRIVER_SOURCE_BYTES: u32 = 1024 * 1024;
const CAMERA_SOURCE_BYTES: u32 = crate::MAX_MESSAGE_BYTES as u32;
const EDIT_BYTES: u32 = 64 * 1024;
pub const EDIT_FETCH_BYTES: usize = 16 * 1024 * 1024;
fn positive(value: u32) -> NonZeroU32 {
    NonZeroU32::new(value).expect("Earth script bound")
}
fn entry(name: &str, arity: usize, optional: bool) -> EntryPoint {
    EntryPoint::Function {
        function: Function::new(name, arity),
        optional,
    }
}
impl Host {
    pub fn phase(self) -> &'static str {
        match self {
            Self::SceneEdit => "scene_edit",
            Self::Camera => "camera",
            Self::Flight => "flight",
        }
    }
    pub fn profile(self) -> Profile {
        let (name, operations, source_bytes, string_bytes, entries) = match self {
            Self::SceneEdit => (
                "earth.scene-edit",
                1_000_000,
                EDIT_BYTES,
                EDIT_FETCH_BYTES as u32,
                vec![EntryPoint::ScriptBody],
            ),
            Self::Camera => (
                "earth.camera",
                100_000,
                CAMERA_SOURCE_BYTES,
                DRIVER_SOURCE_BYTES,
                vec![
                    EntryPoint::ScriptBody,
                    entry("title", 0, true),
                    entry("options", 2, true),
                    entry("start", 3, true),
                    entry("frame", 2, false),
                ],
            ),
            Self::Flight => (
                "earth.flight",
                1_000_000,
                DRIVER_SOURCE_BYTES,
                DRIVER_SOURCE_BYTES,
                vec![
                    EntryPoint::ScriptBody,
                    entry("entities", 0, false),
                    entry("pose", 2, false),
                ],
            ),
        };
        let phase = Phase {
            limits: Limits {
                source_bytes: positive(source_bytes),
                operations: NonZeroU64::new(operations).expect("Earth operation bound"),
                call_levels: positive(32),
                expression_depth: positive(64),
                function_expression_depth: positive(32),
                array_items: positive(1_000_000),
                map_entries: positive(100_000),
                string_bytes: positive(string_bytes),
                variables: positive(1024),
                functions: positive(512),
                ast_nodes: positive(128 * 1024),
            },
            dispatch: DynamicDispatch::NativeConfined,
            strict_map_properties: false,
            entries,
        };
        let effects = if self == Self::SceneEdit {
            ["fetch", "put", "remove"]
                .into_iter()
                .map(|name| Effect {
                    callable: Callable::global(name, 1),
                    phases: BTreeSet::from([self.phase().to_owned()]),
                })
                .collect()
        } else {
            vec![]
        };
        Profile {
            name: name.to_owned(),
            imports: ImportMode::Disabled,
            phases: BTreeMap::from([(self.phase().to_owned(), phase)]),
            mutually_exclusive: vec![],
            effects,
        }
    }
    /// Configure the same base engine for validation and execution. The caller
    /// adds only the bindings that really belong to this native host.
    pub fn engine(self) -> Result<Engine, ProfileError> {
        let profile = self.profile();
        profile.validate()?;
        let mut engine = profile.phases[self.phase()].engine(profile.imports)?;
        super::register(&mut engine);
        Ok(engine)
    }
    pub fn interface(self, engine: &Engine) -> Result<Interface, ProfileError> {
        Interface::capture(&self.profile().phases[self.phase()], engine)
    }
    pub fn validate(self, engine: &mut Engine, source: &str) -> Result<AST, Diagnostic> {
        let profile = self.profile();
        let interface = self.interface(engine).map_err(|error| Diagnostic {
            stage: DiagnosticStage::Profile,
            phase: Some(self.phase().to_owned()),
            message: error.to_string(),
            line: None,
            column: None,
        })?;
        veoveo_rhai::validate(
            &profile,
            engine,
            &BTreeMap::from([(self.phase().to_owned(), interface)]),
            &ModuleInterfaces::empty(),
            source,
        )
        .map(veoveo_rhai::CheckedScript::into_ast)
    }
}
