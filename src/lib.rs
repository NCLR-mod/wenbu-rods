//! Wenbu Rods（温布神杖）：三把右键触发的钓鱼竿。
//!
//! - `wenbu_rods:tnt_rod`：温布 SMP 成名绝技 TNT 轨道炮。在玩家头顶 10 格高的
//!   位置，开局就固定好整片同心圆 TNT 的全部坐标（中心 1 枚 + 半径 2..36 格共
//!   18 圈，合计 541 枚，覆盖直径约 72 格、爆炸边缘约 80 格，可横跨 4 个区块），
//!   随后每 2 tick 由内向外生成一圈，形成圆环形扩散的 TNT 爆炸。
//! - `wenbu_rods:wither_rod`：不再限制白天/夜晚。在玩家头顶 10 格高的区域分 4 波
//!   落下共 120 颗凋零之首（普通黑头 + 蓝色强化头混合），爆炸并附带凋零效果；
//!   地面还会铺一层隐身凋零区域，保证进入范围的目标持续吃到凋零效果。
//! - `wenbu_rods:dog_rod`：在准星目标位置召唤 64 只已驯服、穿着狼铠甲的狗（4 圈）。

use std::collections::{HashMap, VecDeque};
use std::f64::consts::TAU;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

use mod_api::{
    Compound, EntityRef, Hooks, Host, HostSide, InteractionResult, ItemPart, Registrar,
    RegistrationContext, ServerHost, ServerTickEvent, Tag, Text, UseItemEvent,
};

// TNT：在玩家头顶 10 格生成；半径 0（中心）+ 2..36 格，共 18 圈，合计 541 枚。
const TNT_RINGS: usize = 18;
const TNT_RING_STEP: f64 = 2.0;
const TNT_RING_SPACING: f64 = 4.0;
const TNT_WAVE_INTERVAL: u64 = 2;
const TNT_HEIGHT: f64 = 10.0;
const TNT_FUSE: i32 = 30;

// 凋零头雨：4 波，每波 30 颗，共 120 颗，在玩家头顶 10 格附近覆盖半径 12 格。
const WITHER_WAVES: usize = 4;
const WITHER_PER_WAVE: usize = 30;
const WITHER_WAVE_INTERVAL: u64 = 8;
const WITHER_RAIN_RADIUS: f64 = 12.0;
const WITHER_HEIGHT: f64 = 10.0;

const DOG_RADII: [f64; 4] = [2.0, 4.0, 6.0, 8.0];
const SUMMON_TAG: &str = "wenbu_rods_summon";

const COOLDOWN_TNT: u64 = 80;
const COOLDOWN_WITHER: u64 = 30;
const COOLDOWN_DOGS: u64 = 20;

static SERVER_TICKS: AtomicU64 = AtomicU64::new(0);
static LAST_USE: LazyLock<Mutex<HashMap<(u128, u8), u64>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static ACTIVE_TNT: LazyLock<Mutex<Vec<ActiveTnt>>> = LazyLock::new(|| Mutex::new(Vec::new()));
static WITHER_QUEUE: LazyLock<Mutex<VecDeque<WitherCast>>> =
    LazyLock::new(|| Mutex::new(VecDeque::new()));

struct TntRod;
struct WitherRod;
struct DogRod;

#[derive(Clone, Copy)]
enum RodKind {
    Tnt,
    Wither,
    Dogs,
}

/// 一发 TNT 轨道炮。全部圆环坐标在施放那一刻就已经固定，之后只按圈依次生成。
struct ActiveTnt {
    dimension: String,
    rings: Vec<Vec<[f64; 3]>>,
    next_ring: usize,
    next_at: u64,
    fuse: i32,
}

struct WitherCast {
    at: u64,
    dimension: String,
    target: [f64; 3],
    player: u128,
    wave: usize,
}

#[mod_api::horizon_part]
impl ItemPart for TntRod {
    fn use_item(
        &self,
        host: HostSide<'_>,
        event: &mut UseItemEvent<'_>,
    ) -> Option<InteractionResult> {
        fire(host, event.player, RodKind::Tnt);
        Some(InteractionResult::Success)
    }
}

#[mod_api::horizon_part]
impl ItemPart for WitherRod {
    fn use_item(
        &self,
        host: HostSide<'_>,
        event: &mut UseItemEvent<'_>,
    ) -> Option<InteractionResult> {
        fire(host, event.player, RodKind::Wither);
        Some(InteractionResult::Success)
    }
}

#[mod_api::horizon_part]
impl ItemPart for DogRod {
    fn use_item(
        &self,
        host: HostSide<'_>,
        event: &mut UseItemEvent<'_>,
    ) -> Option<InteractionResult> {
        fire(host, event.player, RodKind::Dogs);
        Some(InteractionResult::Success)
    }
}

fn fire(host: HostSide<'_>, player: u128, kind: RodKind) {
    let HostSide::Server(host) = host else {
        return;
    };
    let Some(player_ref) = host.player(player) else {
        return;
    };
    let Some(dimension) = player_ref.dimension(host) else {
        return;
    };
    let (rod_id, cooldown) = match kind {
        RodKind::Tnt => (0u8, COOLDOWN_TNT),
        RodKind::Wither => (1u8, COOLDOWN_WITHER),
        RodKind::Dogs => (2u8, COOLDOWN_DOGS),
    };
    if !take_cooldown(player, rod_id, cooldown) {
        return;
    }
    let dimension = dimension.to_string();
    let entity = player_ref.entity();
    let Some(feet) = entity.position(host) else {
        return;
    };
    // TNT 竿与凋零竿都以玩家自己为中心、头顶 10 格高生成；狗竿仍然打准星目标。
    let target = match kind {
        RodKind::Tnt | RodKind::Wither => feet,
        RodKind::Dogs => aim_point(host, entity, feet),
    };

    let (done, message) = match kind {
        RodKind::Tnt => (
            schedule_orbital_cannon(&dimension, target, player),
            "温布轨道炮已发射：541 枚 TNT 在头顶 10 格围成圆环向外扩散！",
        ),
        RodKind::Wither => (
            schedule_wither_rain(&dimension, target, player),
            "凋零头雨已在头顶 10 格生成 4 波、共 120 颗！",
        ),
        RodKind::Dogs => (
            spawn_dogs(host, &dimension, target, player),
            "铁甲狼群已听令前来！",
        ),
    };
    if done {
        let _ = player_ref.action_bar(host, Text::literal(message));
    }
}

/// 准星命中方块（最远 128 格）时取其上方；没命中就落在玩家面前 24 格。
fn aim_point(host: &dyn Host, entity: EntityRef, feet: [f64; 3]) -> [f64; 3] {
    if let Some(hit) = entity.pick(host, 128.0)
        && !hit.miss
        && !hit.world_border
    {
        return [
            hit.block[0] as f64 + 0.5,
            hit.block[1] as f64 + 1.0,
            hit.block[2] as f64 + 0.5,
        ];
    }
    let look = entity.view_vector(host).unwrap_or([0.0, 0.0, 1.0]);
    let horizontal = (look[0] * look[0] + look[2] * look[2]).sqrt();
    if horizontal > 1e-4 {
        [
            feet[0] + look[0] / horizontal * 24.0,
            feet[1],
            feet[2] + look[2] / horizontal * 24.0,
        ]
    } else {
        [feet[0], feet[1], feet[2] + 24.0]
    }
}

fn take_cooldown(player: u128, rod: u8, cooldown: u64) -> bool {
    let now = SERVER_TICKS.load(Ordering::Relaxed);
    let Ok(mut map) = LAST_USE.lock() else {
        return true;
    };
    let key = (player, rod);
    if let Some(&last) = map.get(&key)
        && now.saturating_sub(last) < cooldown
    {
        return false;
    }
    map.insert(key, now);
    if map.len() > 256 {
        map.retain(|_, &mut at| now.saturating_sub(at) < 800);
    }
    true
}

/// 施放瞬间就把全部圆环 TNT 的位置固定下来（玩家头顶 10 格高），之后按圈依次生成。
fn schedule_orbital_cannon(dimension: &str, player_feet: [f64; 3], player: u128) -> bool {
    let now = SERVER_TICKS.load(Ordering::Relaxed);
    let seed = player as u64
        ^ (player_feet[0].to_bits() << 1)
        ^ player_feet[2].to_bits();
    let center = [
        player_feet[0],
        player_feet[1] + TNT_HEIGHT,
        player_feet[2],
    ];

    let mut rings: Vec<Vec<[f64; 3]>> = Vec::with_capacity(TNT_RINGS + 1);
    // 第 0 圈：正中心 1 枚。
    rings.push(vec![center]);
    for ring in 1..=TNT_RINGS {
        let radius = ring as f64 * TNT_RING_STEP;
        let count = ((TAU * radius / TNT_RING_SPACING).round() as usize).max(6);
        let mut positions = Vec::with_capacity(count);
        for i in 0..count {
            let angle = i as f64 / count as f64 * TAU
                + jitter(seed ^ (ring as u64 * 131 + i as u64)) * 0.12;
            let r = radius
                + jitter(seed ^ (0x9E37_79B9u64 ^ (ring as u64 * 977 + i as u64))) * 0.35;
            positions.push([
                center[0] + angle.cos() * r,
                center[1],
                center[2] + angle.sin() * r,
            ]);
        }
        rings.push(positions);
    }

    let Ok(mut active) = ACTIVE_TNT.lock() else {
        return false;
    };
    if active.len() >= 16 {
        return false;
    }
    active.push(ActiveTnt {
        dimension: dimension.to_string(),
        rings,
        next_ring: 0,
        next_at: now,
        fuse: TNT_FUSE,
    });
    true
}

/// 每 tick 推进 TNT 轨道炮：每 2 tick 取出固定好的一圈生成，外圈依次向外扩散。
fn run_active_tnt(host: &mut dyn ServerHost, now: u64) {
    let mut due = Vec::new();
    {
        let Ok(mut active) = ACTIVE_TNT.lock() else {
            return;
        };
        let mut i = 0;
        while i < active.len() {
            if now >= active[i].next_at {
                let barrage = &mut active[i];
                if let Some(positions) = barrage.rings.get(barrage.next_ring) {
                    due.push((
                        barrage.dimension.clone(),
                        positions.clone(),
                        barrage.fuse,
                    ));
                    barrage.next_ring += 1;
                    barrage.next_at = now + TNT_WAVE_INTERVAL;
                }
                if barrage.next_ring >= barrage.rings.len() {
                    active.remove(i);
                    continue;
                }
            }
            i += 1;
        }
    }
    for (dimension, positions, fuse) in due {
        for pos in positions {
            summon_tnt(host, &dimension, pos, fuse);
        }
    }
}

fn summon_tnt(host: &mut dyn ServerHost, dimension: &str, pos: [f64; 3], fuse: i32) -> bool {
    let mut nbt = Compound::new();
    nbt.insert("fuse".into(), Tag::Short(fuse.clamp(1, 32767) as i16));
    host.summon(dimension, "minecraft:tnt", pos, nbt).is_some()
}

/// 把凋零头雨排成 4 波，每 8 tick 一波；每一波在玩家头顶 10 格附近下 30 颗头。
fn schedule_wither_rain(dimension: &str, player_feet: [f64; 3], player: u128) -> bool {
    let now = SERVER_TICKS.load(Ordering::Relaxed);
    let Ok(mut queue) = WITHER_QUEUE.lock() else {
        return false;
    };
    if queue.len() > 4096 {
        return false;
    }
    for wave in 0..WITHER_WAVES {
        queue.push_back(WitherCast {
            at: now + wave as u64 * WITHER_WAVE_INTERVAL,
            dimension: dimension.to_string(),
            target: player_feet,
            player,
            wave,
        });
    }
    let mut vec: Vec<WitherCast> = queue.drain(..).collect();
    vec.sort_by_key(|c| c.at);
    queue.extend(vec);
    true
}

fn run_wither_queue(host: &mut dyn ServerHost, now: u64) {
    let due: Vec<WitherCast> = {
        let Ok(mut queue) = WITHER_QUEUE.lock() else {
            return;
        };
        let mut due = Vec::new();
        while let Some(front) = queue.front() {
            if front.at > now {
                break;
            }
            if let Some(item) = queue.pop_front() {
                due.push(item);
            }
        }
        due
    };
    for item in due {
        if item.wave == 0 {
            summon_wither_aura(host, &item.dimension, item.target);
        }
        spawn_wither_wave(host, &item.dimension, item.target, item.player, item.wave);
    }
}

fn spawn_wither_wave(
    host: &mut dyn ServerHost,
    dimension: &str,
    target: [f64; 3],
    player: u128,
    wave: usize,
) {
    let seed = player as u64
        ^ 0x57A7_3E12_9B21u64
        ^ (wave as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15)
        ^ target[0].to_bits()
        ^ target[2].to_bits();
    for i in 0..WITHER_PER_WAVE {
        let s = seed ^ (i as u64).wrapping_mul(0xD1B5_4A35_94F4_2E33);
        // 圆盘内均匀撒点，形成一片“头雨”，而不是只砸一个点。
        let r = WITHER_RAIN_RADIUS * rand01(s ^ 0x11).sqrt();
        let theta = rand01(s ^ 0x22) * TAU;
        // 玩家头顶 10 格高附近生成。
        let y = target[1] + WITHER_HEIGHT + rand01(s ^ 0x33) * 1.5;
        let vx = jitter(s ^ 0x44) * 0.15;
        let vz = jitter(s ^ 0x55) * 0.15;
        // 加大下落速度，让头雨更快砸到地面。
        let vy = -(2.0 + rand01(s ^ 0x66) * 0.8);
        let pos = [target[0] + theta.cos() * r, y, target[2] + theta.sin() * r];
        let mut nbt = Compound::new();
        // 大约三分之一是蓝色强化凋零之首（危险头），其余是普通黑色凋零之首，
        // 两种头都会爆炸并施加凋零效果，蓝头爆炸更强。
        let dangerous = rand01(s ^ 0x77) < 0.35;
        nbt.insert("dangerous".into(), Tag::Byte(i8::from(dangerous)));
        nbt.insert(
            "Motion".into(),
            Tag::List(vec![
                Tag::Double(vx.to_bits()),
                Tag::Double(vy.to_bits()),
                Tag::Double(vz.to_bits()),
            ]),
        );
        nbt.insert(
            "Tags".into(),
            Tag::List(vec![Tag::String(SUMMON_TAG.into())]),
        );
        host.summon(dimension, "minecraft:wither_skull", pos, nbt);
    }
}

/// 在落点铺一层几乎看不见的凋零区域：头雨结束后仍会对范围内目标反复施加凋零，
/// 这样即使服务器是简单难度，也能看到“带凋零效果”的凋零掉血。
fn summon_wither_aura(host: &mut dyn ServerHost, dimension: &str, target: [f64; 3]) {
    let mut effect = Compound::new();
    effect.insert("id".into(), Tag::String("minecraft:wither".into()));
    effect.insert("duration".into(), Tag::Int(200));
    effect.insert("amplifier".into(), Tag::Byte(1));
    effect.insert("ambient".into(), Tag::Byte(0));
    effect.insert("show_particles".into(), Tag::Byte(0));

    let mut contents = Compound::new();
    contents.insert(
        "custom_effects".into(),
        Tag::List(vec![Tag::Compound(effect)]),
    );
    contents.insert("custom_color".into(), Tag::Int(0x0034_2A38));

    let mut particle = Compound::new();
    particle.insert("type".into(), Tag::String("minecraft:entity_effect".into()));
    particle.insert(
        "color".into(),
        Tag::List(vec![
            Tag::Float(0.0f32.to_bits()),
            Tag::Float(0.0f32.to_bits()),
            Tag::Float(0.0f32.to_bits()),
            Tag::Float(0.0f32.to_bits()),
        ]),
    );

    let mut nbt = Compound::new();
    nbt.insert("Duration".into(), Tag::Int(100));
    nbt.insert("WaitTime".into(), Tag::Int(10));
    nbt.insert("ReapplicationDelay".into(), Tag::Int(20));
    nbt.insert(
        "Radius".into(),
        Tag::Float((WITHER_RAIN_RADIUS as f32 + 1.0).to_bits()),
    );
    nbt.insert("RadiusPerTick".into(), Tag::Float(0.0f32.to_bits()));
    nbt.insert("potion_contents".into(), Tag::Compound(contents));
    nbt.insert("custom_particle".into(), Tag::Compound(particle));
    nbt.insert(
        "Tags".into(),
        Tag::List(vec![Tag::String(SUMMON_TAG.into())]),
    );
    host.summon(
        dimension,
        "minecraft:area_effect_cloud",
        [target[0], target[1] + 0.5, target[2]],
        nbt,
    );
}

/// 64 只穿狼铠甲的狗：4 圈（10/14/18/22），全部驯服给施放者，并带持久化。
fn spawn_dogs(
    host: &mut dyn ServerHost,
    dimension: &str,
    target: [f64; 3],
    player: u128,
) -> bool {
    let seed = player as u64 ^ 0xD06D_06D0_1234u64 ^ target[0].to_bits() ^ target[2].to_bits();
    let owner = uuid_tag(player);
    let mut spawned = 0u32;
    for (ring, &radius) in DOG_RADII.iter().enumerate() {
        let count = 10 + ring * 4;
        for i in 0..count {
            let angle = i as f64 / count as f64 * TAU
                + jitter(seed ^ (ring as u64 * 733 + i as u64)) * 0.18;
            let r = radius + jitter(seed ^ (0xB529_7A4Eu64 ^ (ring as u64 * 419 + i as u64))) * 0.4;
            let pos = [
                target[0] + angle.cos() * r,
                target[1] + 0.1,
                target[2] + angle.sin() * r,
            ];
            let mut nbt = Compound::new();
            nbt.insert("Tame".into(), Tag::Byte(1));
            nbt.insert("Owner".into(), owner.clone());
            nbt.insert("Sitting".into(), Tag::Byte(0));
            nbt.insert("CollarColor".into(), Tag::Byte(14));
            nbt.insert("PersistenceRequired".into(), Tag::Byte(1));
            nbt.insert(
                "Tags".into(),
                Tag::List(vec![Tag::String(SUMMON_TAG.into())]),
            );
            nbt.insert(
                "equipment".into(),
                Tag::Compound(equipment(&[("body", item_tag("minecraft:wolf_armor"))])),
            );
            if host.summon(dimension, "minecraft:wolf", pos, nbt).is_some() {
                spawned += 1;
            }
        }
    }
    spawned > 0
}

fn equipment(pairs: &[(&str, Compound)]) -> Compound {
    let mut out = Compound::new();
    for &(slot, ref stack) in pairs {
        out.insert(slot.into(), Tag::Compound(stack.clone()));
    }
    out
}

fn item_tag(id: &str) -> Compound {
    let mut out = Compound::new();
    out.insert("id".into(), Tag::String(id.into()));
    out.insert("count".into(), Tag::Int(1));
    out
}

fn uuid_tag(uuid: u128) -> Tag {
    Tag::IntArray(
        (0..4)
            .map(|i| (uuid >> (96 - i * 32)) as i32)
            .collect::<Vec<_>>(),
    )
}

/// 稳定的伪随机 [0, 1)。
fn rand01(seed: u64) -> f64 {
    (jitter(seed) + 1.0) * 0.5
}

/// 稳定的伪随机 [-1, 1)：给同心圆加一点自然抖动，但每次触发形状不会乱跳。
fn jitter(seed: u64) -> f64 {
    let mut x = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    x ^= x >> 33;
    x = x.wrapping_mul(0xff51afd7ed558ccd);
    x ^= x >> 33;
    ((x >> 11) as f64 / ((1u64 << 53) as f64)) * 2.0 - 1.0
}

#[derive(Default)]
struct WenbuRods;

#[mod_api::horizon_mod]
impl Hooks for WenbuRods {
    fn register(&self, registrar: &mut dyn Registrar, _cx: &RegistrationContext) {
        let tnt = registrar.item_key("wenbu_rods:tnt_rod");
        registrar.item_part(tnt, TntRod);
        let wither = registrar.item_key("wenbu_rods:wither_rod");
        registrar.item_part(wither, WitherRod);
        let dogs = registrar.item_key("wenbu_rods:dog_rod");
        registrar.item_part(dogs, DogRod);
    }

    fn server_tick(&self, host: &mut dyn ServerHost, _event: &mut ServerTickEvent<'_>) {
        let now = SERVER_TICKS.fetch_add(1, Ordering::Relaxed) + 1;
        run_active_tnt(host, now);
        run_wither_queue(host, now);
    }
}