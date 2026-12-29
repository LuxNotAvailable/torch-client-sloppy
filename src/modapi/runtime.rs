//! One plugin's sandbox: its `plugin.wasm` in wasmi, the host functions it
//! may call (`docs/MOD_API.md`, "Host functions"), and the calls into it.
//! Every call runs on a step budget (fuel); one that runs out or traps is
//! abandoned.

use std::collections::HashMap;
use std::sync::Arc;

use wasmi::{
    Caller, Config, Engine, Instance, Linker, Memory, Module, Store, StoreLimits,
    StoreLimitsBuilder, TypedFunc,
};

/// Steps one call may take: generous for building a rig; a stuck plugin
/// costs a few hundred ms per call until it's turned off (`MAX_FAILURES`).
const FUEL: u64 = 50_000_000;

/// The most memory a plugin may grow to.
const MEMORY: usize = 128 << 20;

/// Packets a plugin may have waiting for the network thread.
const OUTBOX: usize = 1024;

/// Vanilla's cap on a serverbound custom payload: past it the server kicks.
const MAX_PAYLOAD: usize = 32767;

/// Log lines one call may write; the rest are dropped.
const LOG_LINES: u32 = 64;

/// What a call may ask about: a copy of the world around the block entity,
/// by position.
#[derive(Default)]
pub(super) struct Near {
    /// `block_at`: state ids.
    pub(super) blocks: HashMap<[i32; 3], u16>,
    /// `block_entity_at`: type ids and NBT.
    pub(super) entities: HashMap<[i32; 3], (String, Arc<serde_json::Value>)>,
}

/// How far from its block entity a plugin can see (`block_at`).
pub(super) const NEAR: i32 = 2;

struct HostState {
    /// The mod's id, for its log lines.
    name: String,
    /// What `block_at` answers from during the current call.
    near: Near,
    /// Channels `send` may use beyond the mod's own namespaces: its
    /// registration's `channels`.
    channels: Vec<String>,
    /// Packets `send` queued, oldest first, until the network thread takes
    /// them.
    outbox: Vec<(String, Vec<u8>)>,
    /// Lines `log` wrote during the current call.
    logged: u32,
    limits: StoreLimits,
}

/// Whether a plugin from package `package` may send on `channel`: the
/// package's namespace (`sophisticatedbackpacks` for
/// `sophisticatedbackpacks-3.26.14`), or a channel it reads.
fn may_send(package: &str, channels: &[String], channel: &str) -> bool {
    let Some((ns, path)) = channel.split_once(':') else {
        return false;
    };
    // What a resource location allows: anything else fails the server's decode.
    let valid = |s: &str, extra: &[u8]| {
        !s.is_empty()
            && s.bytes().all(|b| {
                b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || b"_-.".contains(&b)
                    || extra.contains(&b)
            })
    };
    let own = package.split('-').next().unwrap_or(package);
    valid(ns, b"")
        && valid(path, b"/")
        && ns != "minecraft"
        && ns != "neoforge"
        && (ns == own || channels.iter().any(|c| c == channel))
}

pub(super) struct Runtime {
    store: Store<HostState>,
    memory: Memory,
    alloc: TypedFunc<i32, i32>,
    free: TypedFunc<(i32, i32), ()>,
    block_entity: Option<TypedFunc<(i32, i32), i64>>,
    block_tint: Option<TypedFunc<(i32, i32), i64>>,
    block_model: Option<TypedFunc<(i32, i32), i64>>,
    entity: Option<TypedFunc<(i32, i32), i64>>,
    animate_entity: Option<TypedFunc<(i32, i32), i64>>,
    payload: Option<TypedFunc<(i32, i32), i64>>,
    screen: Option<TypedFunc<(i32, i32), i64>>,
    item_tints: Option<TypedFunc<(i32, i32), i64>>,
    fluid: Option<TypedFunc<(i32, i32), i64>>,
    tick: Option<TypedFunc<(i32, i32), i64>>,
    entity_motion: Option<TypedFunc<(i32, i32), i64>>,
    key: Option<TypedFunc<(i32, i32), i64>>,
    screen_input: Option<TypedFunc<(i32, i32), i64>>,
    pub(super) registration: torch_mod_api::Registration,
}

fn mem_slice(memory: &Memory, store: impl wasmi::AsContext, ptr: i32, len: i32) -> Option<Vec<u8>> {
    let data = memory.data(&store);
    let start = usize::try_from(ptr).ok()?;
    let end = start.checked_add(usize::try_from(len).ok()?)?;
    data.get(start..end).map(<[u8]>::to_vec)
}

/// A host answer into the plugin's `out` buffer of `cap` bytes: its length,
/// or (when it doesn't fit) the length needed, for a second call.
fn write_answer(caller: &mut Caller<'_, HostState>, bytes: &[u8], out: i32, cap: i32) -> i32 {
    if bytes.len() > usize::try_from(cap).unwrap_or(0) {
        return bytes.len() as i32;
    }
    let Some(memory) = caller.get_export("memory").and_then(|e| e.into_memory()) else {
        return 0;
    };
    match memory.write(caller, out.max(0) as usize, bytes) {
        Ok(()) => bytes.len() as i32,
        Err(_) => 0,
    }
}

impl Runtime {
    /// Loads `wasm` and runs its `torch_init`. `name` tags its log lines.
    pub(super) fn load(name: &str, wasm: &[u8]) -> Result<Runtime, String> {
        let mut config = Config::default();
        config.consume_fuel(true);
        let engine = Engine::new(&config);
        let module = Module::new(&engine, wasm).map_err(|e| e.to_string())?;
        let mut store = Store::new(
            &engine,
            HostState {
                name: name.to_owned(),
                near: Near::default(),
                channels: Vec::new(),
                outbox: Vec::new(),
                logged: 0,
                limits: StoreLimitsBuilder::new()
                    .memory_size(MEMORY)
                    .table_elements(1 << 16)
                    .instances(1)
                    .build(),
            },
        );
        store.limiter(|state| &mut state.limits);
        let mut linker = <Linker<HostState>>::new(&engine);
        linker
            .func_wrap(
                "torch",
                "log",
                |mut caller: Caller<'_, HostState>, ptr: i32, len: i32| {
                    let Some(memory) = caller.get_export("memory").and_then(|e| e.into_memory())
                    else {
                        return;
                    };
                    caller.data_mut().logged += 1;
                    if caller.data().logged > LOG_LINES {
                        return;
                    }
                    if let Some(bytes) = mem_slice(&memory, &caller, ptr, len.min(4096)) {
                        let name = &caller.data().name;
                        crate::log_info!("modapi", "{name}: {}", String::from_utf8_lossy(&bytes));
                    }
                },
            )
            .map_err(|e| e.to_string())?;
        linker
            .func_wrap(
                "torch",
                "block_at",
                |mut caller: Caller<'_, HostState>,
                 x: i32,
                 y: i32,
                 z: i32,
                 out: i32,
                 cap: i32|
                 -> i32 {
                    let answer = caller.data().near.blocks.get(&[x, y, z]).and_then(|&id| {
                        let state = azalea::block::BlockState::try_from(u32::from(id))
                            .ok()
                            .or_else(|| {
                                Some(azalea::block::BlockState::from_network(u32::from(id)))
                            })?;
                        let info = crate::blocks::info::info(state);
                        let block = if info.id.contains(':') {
                            info.id.to_owned()
                        } else {
                            format!("minecraft:{}", info.id)
                        };
                        Some(serde_json::json!({"block": block, "props": info.map()}).to_string())
                    });
                    let Some(answer) = answer else { return 0 };
                    write_answer(&mut caller, answer.as_bytes(), out, cap)
                },
            )
            .map_err(|e| e.to_string())?;
        linker
            .func_wrap(
                "torch",
                "block_entity_at",
                |mut caller: Caller<'_, HostState>,
                 x: i32,
                 y: i32,
                 z: i32,
                 out: i32,
                 cap: i32|
                 -> i32 {
                    let answer = (caller.data().near.entities.get(&[x, y, z]))
                        .map(|(kind, nbt)| serde_json::json!({"type": kind, "nbt": **nbt}));
                    let Some(answer) = answer else { return 0 };
                    write_answer(&mut caller, answer.to_string().as_bytes(), out, cap)
                },
            )
            .map_err(|e| e.to_string())?;
        linker
            .func_wrap(
                "torch",
                "send",
                |mut caller: Caller<'_, HostState>,
                 channel: i32,
                 channel_len: i32,
                 data: i32,
                 data_len: i32| {
                    let Some(memory) = caller.get_export("memory").and_then(|e| e.into_memory())
                    else {
                        return;
                    };
                    let (Some(channel), Some(data)) = (
                        mem_slice(&memory, &caller, channel, channel_len),
                        mem_slice(&memory, &caller, data, data_len),
                    ) else {
                        return;
                    };
                    let channel = String::from_utf8_lossy(&channel).into_owned();
                    let state = caller.data_mut();
                    if data.len() > MAX_PAYLOAD || state.outbox.len() >= OUTBOX {
                        crate::log_warn!(
                            "modapi",
                            "{}: dropped a {}-byte packet on {channel}",
                            state.name,
                            data.len()
                        );
                    } else if may_send(&state.name, &state.channels, &channel) {
                        state.outbox.push((channel, data));
                    } else {
                        crate::log_warn!("modapi", "{}: may not send on {channel}", state.name);
                    }
                },
            )
            .map_err(|e| e.to_string())?;
        linker
            .func_wrap(
                "torch",
                "player",
                |mut caller: Caller<'_, HostState>, out: i32, cap: i32| -> i32 {
                    let Some(answer) = super::player_json() else {
                        return 0;
                    };
                    write_answer(&mut caller, answer.as_bytes(), out, cap)
                },
            )
            .map_err(|e| e.to_string())?;
        linker
            .func_wrap(
                "torch",
                "block_quads",
                |mut caller: Caller<'_, HostState>,
                 ptr: i32,
                 len: i32,
                 out: i32,
                 cap: i32|
                 -> i32 {
                    let Some(memory) = caller.get_export("memory").and_then(|e| e.into_memory())
                    else {
                        return 0;
                    };
                    let state = mem_slice(&memory, &caller, ptr, len)
                        .and_then(|s| serde_json::from_slice(&s).ok());
                    let Some(state) = state else { return 0 };
                    let quads = super::block_models::block_quads(&state);
                    let answer = serde_json::to_vec(&quads).unwrap_or_default();
                    write_answer(&mut caller, &answer, out, cap)
                },
            )
            .map_err(|e| e.to_string())?;
        store.set_fuel(FUEL).map_err(|e| e.to_string())?;
        let instance: Instance = linker
            .instantiate_and_start(&mut store, &module)
            .map_err(|e| e.to_string())?;
        let memory = instance
            .get_memory(&store, "memory")
            .ok_or("it exports no memory")?;
        let api = instance
            .get_typed_func::<(), i32>(&store, "torch_api")
            .map_err(|e| e.to_string())?
            .call(&mut store, ())
            .map_err(|e| e.to_string())?;
        // Each version reshapes the views: only plugins built for this one
        // load (re-convert the mod for a new client).
        if api != torch_mod_api::API_VERSION {
            return Err(format!(
                "it's built for mod API {api}; this client has {}",
                torch_mod_api::API_VERSION
            ));
        }
        fn missing(name: &'static str) -> impl Fn(wasmi::Error) -> String {
            move |e| format!("{name}: {e}")
        }
        let alloc = instance
            .get_typed_func::<i32, i32>(&store, "torch_alloc")
            .map_err(missing("torch_alloc"))?;
        let free = instance
            .get_typed_func::<(i32, i32), ()>(&store, "torch_free")
            .map_err(missing("torch_free"))?;
        let init = instance
            .get_typed_func::<(), i64>(&store, "torch_init")
            .map_err(missing("torch_init"))?;
        let block_entity = instance
            .get_typed_func::<(i32, i32), i64>(&store, "torch_block_entity")
            .ok();
        // Plugins built before the tint hook don't export it.
        let block_tint = instance
            .get_typed_func::<(i32, i32), i64>(&store, "torch_block_tint")
            .ok();
        let block_model = instance
            .get_typed_func::<(i32, i32), i64>(&store, "torch_block_model")
            .ok();
        let entity = instance
            .get_typed_func::<(i32, i32), i64>(&store, "torch_entity")
            .ok();
        let animate_entity = instance
            .get_typed_func::<(i32, i32), i64>(&store, "torch_animate_entity")
            .ok();
        let payload = instance
            .get_typed_func::<(i32, i32), i64>(&store, "torch_payload")
            .ok();
        let screen = instance
            .get_typed_func::<(i32, i32), i64>(&store, "torch_screen")
            .ok();
        let item_tints = instance
            .get_typed_func::<(i32, i32), i64>(&store, "torch_item_tints")
            .ok();
        let fluid = instance
            .get_typed_func::<(i32, i32), i64>(&store, "torch_fluid")
            .ok();
        let tick = instance
            .get_typed_func::<(i32, i32), i64>(&store, "torch_tick")
            .ok();
        let entity_motion = instance
            .get_typed_func::<(i32, i32), i64>(&store, "torch_entity_motion")
            .ok();
        let key = instance
            .get_typed_func::<(i32, i32), i64>(&store, "torch_key")
            .ok();
        let screen_input = instance
            .get_typed_func::<(i32, i32), i64>(&store, "torch_screen_input")
            .ok();
        let mut runtime = Runtime {
            store,
            memory,
            alloc,
            free,
            block_entity,
            block_tint,
            block_model,
            entity,
            animate_entity,
            payload,
            screen,
            item_tints,
            fluid,
            tick,
            entity_motion,
            key,
            screen_input,
            registration: torch_mod_api::Registration::default(),
        };
        let packed = runtime.call_fuelled(|store| init.call(store, ()))?;
        let bytes = runtime.take_result(packed)?;
        runtime.registration =
            serde_json::from_slice(&bytes).map_err(|e| format!("its registration: {e}"))?;
        runtime.store.data_mut().channels = runtime.registration.channels.clone();
        Ok(runtime)
    }

    /// Input on its screen: what it does about it.
    pub(super) fn screen_input(
        &mut self,
        event: &[u8],
        near: Near,
    ) -> Result<torch_mod_api::ScreenAnswer, String> {
        let func = self.screen_input.ok_or("it has no torch_screen_input")?;
        let (ptr, len) = self.put(event)?;
        self.store.data_mut().near = near;
        let packed = self.call_fuelled(|store| func.call(store, (ptr, len)));
        self.store.data_mut().near = Near::default();
        let free = self.free;
        let _ = self.call_fuelled(|store| free.call(store, (ptr, len)));
        let bytes = self.take_result(packed?)?;
        serde_json::from_slice(&bytes).map_err(|e| format!("its screen answer: {e}"))
    }

    /// The packets it sent since the last call, oldest first.
    pub(super) fn take_sent(&mut self) -> Vec<(String, Vec<u8>)> {
        std::mem::take(&mut self.store.data_mut().outbox)
    }

    /// One of its keys pressed, from the view as JSON.
    pub(super) fn key(&mut self, view: &[u8]) -> Result<(), String> {
        let func = self.key.ok_or("it has no torch_key")?;
        let (ptr, len) = self.put(view)?;
        let packed = self.call_fuelled(|store| func.call(store, (ptr, len)));
        let free = self.free;
        let _ = self.call_fuelled(|store| free.call(store, (ptr, len)));
        self.take_result(packed?).map(drop)
    }

    fn call_fuelled<R>(
        &mut self,
        call: impl FnOnce(&mut Store<HostState>) -> Result<R, wasmi::Error>,
    ) -> Result<R, String> {
        self.store.set_fuel(FUEL).map_err(|e| e.to_string())?;
        self.store.data_mut().logged = 0;
        call(&mut self.store).map_err(|e| e.to_string())
    }

    /// The bytes of a `ptr << 32 | len` result, freed in the plugin.
    fn take_result(&mut self, packed: i64) -> Result<Vec<u8>, String> {
        let (ptr, len) = ((packed as u64 >> 32) as u32, packed as u32);
        let (ptr, len) = (
            i32::try_from(ptr).map_err(|_| "a result past its memory")?,
            i32::try_from(len).map_err(|_| "a result past its memory")?,
        );
        let bytes =
            mem_slice(&self.memory, &self.store, ptr, len).ok_or("a result past its memory")?;
        let free = self.free;
        self.call_fuelled(|store| free.call(store, (ptr, len)))?;
        Ok(bytes)
    }

    /// Writes `input` into a buffer the plugin allocated.
    fn put(&mut self, input: &[u8]) -> Result<(i32, i32), String> {
        let len = i32::try_from(input.len()).map_err(|_| "input too large")?;
        let alloc = self.alloc;
        let ptr = self.call_fuelled(|store| alloc.call(store, len))?;
        self.memory
            .write(&mut self.store, ptr.max(0) as usize, input)
            .map_err(|e| e.to_string())?;
        Ok((ptr, len))
    }

    /// A mod packet on `channel`, for the plugin to keep.
    pub(super) fn payload(
        &mut self,
        channel: &str,
        data: &[u8],
    ) -> Result<torch_mod_api::Redraw, String> {
        let func = self.payload.ok_or("it has no torch_payload")?;
        let name = u16::try_from(channel.len()).map_err(|_| "channel name too long")?;
        let mut input = Vec::with_capacity(2 + channel.len() + data.len());
        input.extend(name.to_be_bytes());
        input.extend(channel.as_bytes());
        input.extend(data);
        let (ptr, len) = self.put(&input)?;
        let packed = self.call_fuelled(|store| func.call(store, (ptr, len)));
        let free = self.free;
        let _ = self.call_fuelled(|store| free.call(store, (ptr, len)));
        let bytes = self.take_result(packed?)?;
        serde_json::from_slice(&bytes).map_err(|e| format!("its redraw: {e}"))
    }

    /// An entity's rig, from its view as JSON.
    pub(super) fn entity(&mut self, view: &[u8]) -> Result<torch_mod_api::Rig, String> {
        let func = self.entity.ok_or("it has no torch_entity")?;
        let (ptr, len) = self.put(view)?;
        let packed = self.call_fuelled(|store| func.call(store, (ptr, len)));
        let free = self.free;
        let _ = self.call_fuelled(|store| free.call(store, (ptr, len)));
        let bytes = self.take_result(packed?)?;
        serde_json::from_slice(&bytes).map_err(|e| format!("its entity rig: {e}"))
    }

    /// An entity's pose for this tick, from its view as JSON.
    pub(super) fn animate_entity(
        &mut self,
        view: &[u8],
    ) -> Result<torch_mod_api::EntityPose, String> {
        let func = self
            .animate_entity
            .ok_or("it has no torch_animate_entity")?;
        let (ptr, len) = self.put(view)?;
        let packed = self.call_fuelled(|store| func.call(store, (ptr, len)));
        let free = self.free;
        let _ = self.call_fuelled(|store| free.call(store, (ptr, len)));
        let bytes = self.take_result(packed?)?;
        serde_json::from_slice(&bytes).map_err(|e| format!("its entity pose: {e}"))
    }

    /// A menu's screen, from its view as JSON; `None` for the client's own.
    /// `near` answers `block_entity_at`.
    pub(super) fn screen(
        &mut self,
        view: &[u8],
        near: Near,
    ) -> Result<Option<torch_mod_api::Screen>, String> {
        let func = self.screen.ok_or("it has no torch_screen")?;
        let (ptr, len) = self.put(view)?;
        self.store.data_mut().near = near;
        let packed = self.call_fuelled(|store| func.call(store, (ptr, len)));
        self.store.data_mut().near = Near::default();
        let free = self.free;
        let _ = self.call_fuelled(|store| free.call(store, (ptr, len)));
        let bytes = self.take_result(packed?)?;
        serde_json::from_slice(&bytes).map_err(|e| format!("its screen: {e}"))
    }

    /// One client tick of a block entity: its rig after the tick. `near`
    /// answers `block_at`, as for `block_entity`.
    pub(super) fn tick(&mut self, view: &[u8], near: Near) -> Result<torch_mod_api::Rig, String> {
        let func = self.tick.ok_or("it has no torch_tick")?;
        let (ptr, len) = self.put(view)?;
        self.store.data_mut().near = near;
        let packed = self.call_fuelled(|store| func.call(store, (ptr, len)));
        self.store.data_mut().near = Near::default();
        let free = self.free;
        let _ = self.call_fuelled(|store| free.call(store, (ptr, len)));
        let bytes = self.take_result(packed?)?;
        serde_json::from_slice(&bytes).map_err(|e| format!("its ticked rig: {e}"))
    }

    /// What a block entity does to the local player this tick.
    pub(super) fn entity_motion(&mut self, view: &[u8]) -> Result<torch_mod_api::Motion, String> {
        let func = self.entity_motion.ok_or("it has no torch_entity_motion")?;
        let (ptr, len) = self.put(view)?;
        let packed = self.call_fuelled(|store| func.call(store, (ptr, len)));
        let free = self.free;
        let _ = self.call_fuelled(|store| free.call(store, (ptr, len)));
        let bytes = self.take_result(packed?)?;
        serde_json::from_slice(&bytes).map_err(|e| format!("its motion: {e}"))
    }

    /// A fluid's look, from its view as JSON.
    pub(super) fn fluid(
        &mut self,
        view: &[u8],
    ) -> Result<Option<torch_mod_api::FluidLook>, String> {
        let func = self.fluid.ok_or("it has no torch_fluid")?;
        let (ptr, len) = self.put(view)?;
        let packed = self.call_fuelled(|store| func.call(store, (ptr, len)));
        let free = self.free;
        let _ = self.call_fuelled(|store| free.call(store, (ptr, len)));
        let bytes = self.take_result(packed?)?;
        serde_json::from_slice(&bytes).map_err(|e| format!("its fluid look: {e}"))
    }

    /// An item's tint colours, from its view as JSON.
    pub(super) fn item_tints(&mut self, view: &[u8]) -> Result<Vec<u32>, String> {
        let func = self.item_tints.ok_or("it has no torch_item_tints")?;
        let (ptr, len) = self.put(view)?;
        let packed = self.call_fuelled(|store| func.call(store, (ptr, len)));
        let free = self.free;
        let _ = self.call_fuelled(|store| free.call(store, (ptr, len)));
        let bytes = self.take_result(packed?)?;
        serde_json::from_slice(&bytes).map_err(|e| format!("its item tints: {e}"))
    }

    /// A block's model cut from others', from its view as JSON.
    pub(super) fn block_model(
        &mut self,
        view: &[u8],
    ) -> Result<Vec<torch_mod_api::BlockPart>, String> {
        let func = self.block_model.ok_or("it has no torch_block_model")?;
        let (ptr, len) = self.put(view)?;
        let packed = self.call_fuelled(|store| func.call(store, (ptr, len)));
        let free = self.free;
        let _ = self.call_fuelled(|store| free.call(store, (ptr, len)));
        let bytes = self.take_result(packed?)?;
        serde_json::from_slice(&bytes).map_err(|e| format!("its block model: {e}"))
    }

    /// A block state's tint, from its view as JSON.
    pub(super) fn block_tint(&mut self, view: &[u8]) -> Result<torch_mod_api::Tint, String> {
        let func = self.block_tint.ok_or("it has no torch_block_tint")?;
        let (ptr, len) = self.put(view)?;
        let packed = self.call_fuelled(|store| func.call(store, (ptr, len)));
        let free = self.free;
        let _ = self.call_fuelled(|store| free.call(store, (ptr, len)));
        let bytes = self.take_result(packed?)?;
        serde_json::from_slice(&bytes).map_err(|e| format!("its tint: {e}"))
    }

    /// A block entity's rig, from its view as JSON. `near` answers the
    /// plugin's `block_at` calls.
    pub(super) fn block_entity(
        &mut self,
        view: &[u8],
        near: Near,
    ) -> Result<torch_mod_api::Rig, String> {
        let func = self.block_entity.ok_or("it has no torch_block_entity")?;
        let (ptr, len) = self.put(view)?;
        self.store.data_mut().near = near;
        let packed = self.call_fuelled(|store| func.call(store, (ptr, len)));
        self.store.data_mut().near = Near::default();
        let free = self.free;
        // The input buffer is the plugin's to free whether or not it worked.
        let _ = self.call_fuelled(|store| free.call(store, (ptr, len)));
        let bytes = self.take_result(packed?)?;
        serde_json::from_slice(&bytes).map_err(|e| format!("its rig: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::may_send;

    #[test]
    fn a_plugin_sends_on_its_mod_s_channels_only() {
        let theirs = ["othermod:sync".to_owned()];
        assert!(may_send(
            "sophisticatedbackpacks-3.26.14",
            &[],
            "sophisticatedbackpacks:open"
        ));
        assert!(may_send("example", &theirs, "othermod:sync"));
        assert!(!may_send("example", &theirs, "othermod:other"));
        assert!(!may_send("example", &[], "minecraft:brand"));
        assert!(!may_send("minecraft", &[], "minecraft:brand"));
        assert!(!may_send("example", &[], "no_namespace"));
        // The server can't decode these: the player would be kicked.
        assert!(!may_send("example", &[], "example:Open"));
        assert!(!may_send("example", &[], "example:a b"));
        assert!(!may_send("example", &[], "example:"));
        assert!(may_send("example", &[], "example:menu/open_2"));
    }
}
