//! A bot as a sandboxed WebAssembly module (docs/bot-abi.md).
//!
//! The module may import nothing but `libaw.ask`: no WASI, so no clock, randomness, files or
//! network. Each call runs on a fuel budget (wasmtime's count of executed instructions), so a
//! bot gets the same budget on any machine and a replay runs out at the same point. Memory is
//! capped. Every decision runs on a fresh instance, so a decision depends on its view alone: a
//! private bot's single decision can then be proven on its own (docs/proofs.md).
//!
//! Determinism (docs/bot-abi.md, "Determinism"): wasmtime is pinned to one exact version
//! (Cargo.toml), NaNs are canonicalized and relaxed SIMD takes its deterministic lowering, the
//! settings wasmtime's own record-and-replay requires, so a module computes the same bits on
//! x86-64 and aarch64. The wasm stack limit is fixed. Instantiation (a `start` function, data
//! and global initializers) runs on the decision's fuel, and every `libaw.ask` costs fuel for
//! the host's work (`ask_fuel`), so nothing a bot does is free.

use libaw::actions::Action;
use libaw::State;
use wasmtime::{Caller, Config, Engine, Extern, Instance, Linker, Module, Store, StoreLimits, StoreLimitsBuilder, TypedFunc};

/// Limits for every bot alike.
#[derive(Clone, Copy, Debug)]
pub struct Limits {
    /// Fuel (roughly instructions) for one decision: instantiating the module, the `arena_pick`
    /// call, and the host's answers to its asks (`ask_fuel`).
    pub fuel_per_action: u64,
    /// Linear memory, bytes.
    pub memory: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits { fuel_per_action: 2_000_000_000, memory: 64 << 20 }
    }
}

/// The wasm stack limit, in bytes: wasmtime 50's default, pinned so a version change can't move
/// the point where deep recursion traps. Native stack use per wasm frame differs by architecture,
/// so a bot recursing near this limit could trap on one machine and not another: the referee and
/// its rerun are x86-64 (docs/bot-abi.md).
pub const MAX_WASM_STACK: usize = 512 << 10;

/// What a `libaw.ask` costs, in fuel, on top of the bot's own instructions (which include its
/// `arena_alloc` call for the answer). A flat charge per call, plus one per byte of the answer;
/// `BASELINE`, which runs libaw's baseline policy on the view, is charged per legal action
/// instead, since each one is simulated and scored. The rates are wasmtime fuel for the same
/// host time, measured on the pilot bots and rounded up (docs/bot-abi.md, "What things cost").
pub const ASK_FUEL_PER_CALL: u64 = 2_000;
pub const ASK_FUEL_PER_BYTE: u64 = 32;
pub const ASK_FUEL_PER_BASELINE_ACTION: u64 = 40_000;

/// The fuel one ask costs: `kind` asked, the decision's legal list's length, and the answer's
/// length in bytes.
pub fn ask_fuel(kind: i32, legal: usize, answer_bytes: usize) -> u64 {
    let work = if kind == arena_abi::BASELINE {
        legal as u64 * ASK_FUEL_PER_BASELINE_ACTION
    } else {
        answer_bytes as u64 * ASK_FUEL_PER_BYTE
    };
    ASK_FUEL_PER_CALL + work
}

/// The wasmtime settings every bot runs under.
pub fn engine_config() -> Config {
    let mut cfg = Config::new();
    cfg.consume_fuel(true);
    cfg.cranelift_nan_canonicalization(true);
    cfg.relaxed_simd_deterministic(true);
    // By default a module's data becomes an image padded to the host's memory page. Linux maps it for
    // free; a Mac copies it and charges fuel by the byte, padding too. Copied segment by segment, it
    // costs its own size on every machine.
    cfg.memory_init_cow(false);
    cfg.max_wasm_stack(MAX_WASM_STACK);
    cfg
}

/// What the host functions see during a call: the seat's own view of the game.
struct Ctx {
    view: State,
    /// This decision's legal list, which `arena_pick` indexes.
    legal: Vec<Action>,
    limits: StoreLimits,
    queries: u64,
    /// Fuel charged for the host's answers this decision.
    ask_fuel: u64,
}

/// Why a call gave no usable action.
#[derive(Debug, Clone, PartialEq)]
pub enum Fault {
    /// Ran out of fuel.
    OutOfFuel,
    /// Trapped otherwise (panic, bad pointer, memory limit), or returned a bad reply.
    Trap(String),
}

pub struct Reply {
    /// The legal action the bot picked; None if its pick wasn't -1 or an index into the list.
    pub action: Result<Option<Action>, Fault>,
    /// Fuel the decision used: instantiation, the bot's instructions and its asks.
    pub fuel_used: u64,
    pub queries: u64,
    /// The part of `fuel_used` charged for the host's answers.
    pub ask_fuel: u64,
}

pub struct WasmBot {
    pub name: String,
    /// sha256 of the module bytes, as recorded in the game.
    pub hash: String,
    engine: Engine,
    module: Module,
    linker: Linker<Ctx>,
    limits: Limits,
    live: Option<(Store<Ctx>, Instance)>,
}

fn pack(ptr: u32, len: u32) -> i64 {
    ((ptr as u64) << 32 | len as u64) as i64
}
impl WasmBot {
    pub fn new(name: &str, wasm: &[u8], limits: Limits) -> Result<WasmBot, String> {
        let engine = Engine::new(&engine_config()).map_err(|e| e.to_string())?;
        let module = Module::new(&engine, wasm).map_err(|e| format!("not a wasm module: {e}"))?;
        for imp in module.imports() {
            if (imp.module(), imp.name()) != ("libaw", "ask") {
                return Err(format!("imports {}.{}: bots may import only libaw.ask", imp.module(), imp.name()));
            }
        }
        let mut linker = Linker::new(&engine);
        linker
            .func_wrap("libaw", "ask", |mut caller: Caller<'_, Ctx>, kind: i32, arg: i32| -> wasmtime::Result<i64> {
                caller.data_mut().queries += 1;
                let out = arena_abi::answer(&caller.data().view, &caller.data().legal, kind, arg);
                // The host's work costs fuel; a bot that can't pay runs out here.
                let cost = ask_fuel(kind, caller.data().legal.len(), out.len());
                let left = caller.get_fuel()?;
                if left < cost {
                    caller.set_fuel(0)?;
                    return Err(wasmtime::Trap::OutOfFuel.into());
                }
                caller.set_fuel(left - cost)?;
                caller.data_mut().ask_fuel += cost;
                let Some(Extern::Memory(mem)) = caller.get_export("memory") else { wasmtime::bail!("no memory export") };
                let Some(Extern::Func(alloc)) = caller.get_export("arena_alloc") else { wasmtime::bail!("no arena_alloc export") };
                let at = alloc.typed::<i32, i32>(&caller)?.call(&mut caller, out.len() as i32)?;
                mem.write(&mut caller, at as u32 as usize, &out)?;
                Ok(pack(at as u32, out.len() as u32))
            })
            .map_err(|e| e.to_string())?;
        use sha2::Digest;
        let hash = format!("{:x}", sha2::Sha256::digest(wasm));
        Ok(WasmBot { name: name.to_string(), hash, engine, module, linker, limits, live: None })
    }

    fn instance(&mut self, view: State) -> Result<(), (Fault, u64)> {
        let legal = arena_abi::legal(&view);
        let limits = StoreLimitsBuilder::new().memory_size(self.limits.memory).instances(1).tables(4).memories(1).build();
        let mut store = Store::new(&self.engine, Ctx { view, legal, limits, queries: 0, ask_fuel: 0 });
        store.limiter(|c| &mut c.limits);
        // One budget for the whole decision: instantiation (a start function, initializers) draws
        // on it too, and act() doesn't refill it.
        store.set_fuel(self.limits.fuel_per_action).map_err(|e| (Fault::Trap(e.to_string()), 0))?;
        let res = self.linker.instantiate(&mut store, &self.module);
        let used = self.limits.fuel_per_action - store.get_fuel().unwrap_or(0);
        match res {
            Ok(inst) => {
                self.live = Some((store, inst));
                Ok(())
            }
            Err(e) => {
                let out = store.get_fuel().unwrap_or(0) == 0 || matches!(e.downcast_ref::<wasmtime::Trap>(), Some(wasmtime::Trap::OutOfFuel));
                Err((if out { Fault::OutOfFuel } else { Fault::Trap(format!("instantiate: {e}")) }, used))
            }
        }
    }

    /// One decision for the seat to move in `view`: the bot picks from the legal list.
    pub fn act(&mut self, view: State) -> Reply {
        let seat = view.current;
        if let Err((fault, fuel_used)) = self.instance(view) {
            self.live = None;
            return Reply { action: Err(fault), fuel_used, queries: 0, ask_fuel: 0 };
        }
        let budget = self.limits.fuel_per_action;
        let (store, inst) = self.live.as_mut().unwrap();
        let res = (|| -> wasmtime::Result<Option<Action>> {
            let pick: TypedFunc<i32, i32> = inst.get_typed_func(&mut *store, "arena_pick")?;
            let i = pick.call(&mut *store, seat as i32)?;
            Ok(arena_abi::resolve(&store.data().legal, i))
        })();
        let left = store.get_fuel().unwrap_or(0);
        let (queries, ask_fuel) = (store.data().queries, store.data().ask_fuel);
        let fuel_used = budget - left;
        let action = match res {
            Ok(v) => Ok(v),
            Err(e) => {
                let fault = if left == 0 || matches!(e.downcast_ref::<wasmtime::Trap>(), Some(wasmtime::Trap::OutOfFuel)) {
                    Fault::OutOfFuel
                } else {
                    Fault::Trap(format!("{e:#}").chars().take(300).collect())
                };
                Err(fault)
            }
        };
        Reply { action, fuel_used, queries, ask_fuel }
    }
}
