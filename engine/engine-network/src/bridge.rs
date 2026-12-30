//! Мост между сетевым потоком и миром сцены: репликация объектов, RPC и состояний.
//!
//! Порядок вызовов в одном шаге скриптового потока:
//! 1. [`NetworkBridge::receive`] — входящие события и сообщения;
//! 2. скрипты (`ScriptHost::update`);
//! 3. [`NetworkBridge::apply`] — запросы скриптов (`ScriptHost::drain_network_requests`);
//! 4. [`NetworkBridge::tick`] — новые spawn-корни, удаления, состояния, интерполяция, порог ошибок.
//!
//! Мир меняется через [`WorldSink`]: реализация в runtime и editor оборачивает `ScriptHost`, чтобы
//! spawn и despawn шли по тому же пути, что у скриптов. Сам `engine-network` от скриптов не зависит.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use engine_scene::ScenePosition;
use engine_scene::network::{
    NetAuthority, NetEvent, NetId, NetMode, NetRequest, NetTarget, NetworkTransformComponent,
    PeerId, SERVER_PEER_ID, scene_net_id,
};
use engine_scene::{ObjectHandle, ParamValue, SpawnOptions, World};
use log::{debug, error, warn};

use crate::interest::{self, RootInfo};
use crate::interpolation::{Clock, Sample, push_sample, sample_at};
use crate::replication::{
    self, ChildBody, MASK_POSITION, MASK_ROTATION, MASK_SCALE, Message, Pose, PoseCodec, SnapItem,
    SpawnBody, StateItem, child_net_id, state_batches, sync_mask,
};
use crate::{Channel, NetError, NetworkEvent, NetworkHandle};

/// Число ошибок от одного участника за окно, после которого он отключается.
pub const FAULT_LIMIT: u32 = 32;
/// Окно подсчёта ошибок участника.
pub const FAULT_WINDOW: Duration = Duration::from_secs(10);
/// Наибольший интервал между keyframe состояния, даже если оно не менялось.
const KEYFRAME_INTERVAL: Duration = Duration::from_secs(1);
/// Наибольший объём надёжных сообщений участника, ждущих места в очереди команд. Переполнение
/// отключает участника: его очередь не может расти без предела, а остальные участники не ждут её.
const RETRY_BYTES_LIMIT: usize = 4 * 1024 * 1024;
/// Наименьший интервал между снимками по запросу одного участника. Более частые запросы — ошибки.
const RESYNC_INTERVAL: Duration = Duration::from_secs(5);
/// Наибольшее число удалённых сетевых id, которые помнятся: состояние к ним не буферизуется.
const REMOVED_LIMIT: usize = 65_536;
/// Наибольшее число состояний неизвестных объектов, которые буферизуются.
const BUFFER_LIMIT: usize = 4096;
/// Причина отключения участника за ошибки сообщений.
const FAULT_REASON: &str = "слишком много ошибок в сетевых сообщениях";
/// Причина отключения участника, чья очередь повторной отправки переполнена.
pub(crate) const RETRY_REASON: &str = "очередь надёжных сообщений переполнена";
/// Причина отключения клиента, которому не удалось создать объект дважды подряд.
const SPAWN_REASON: &str = "не удалось создать сетевой объект после повторного запроса";
/// Наибольшее число состояний, которые сервер шлёт за тик всем участникам вместе (с фильтром).
const STATE_ITEMS_PER_TICK: usize = 512;
/// Наибольшее число объектных RPC, ждущих создания адресата у клиента, и их суммарный размер.
const RPC_QUEUE_MESSAGES: usize = 256;
const RPC_QUEUE_BYTES: usize = 256 * 1024;

/// Отправка и приём сообщений. [`NetworkHandle`] реализует его поверх сетевого потока;
/// тесты подставляют свою реализацию.
pub trait NetLink {
    fn send(&self, target: NetTarget, channel: Channel, bytes: &[u8]) -> Result<(), NetError>;
    fn disconnect(&self, peer: PeerId, reason: &str) -> Result<(), NetError>;
    fn poll_events(&self) -> Vec<NetworkEvent>;
    /// Шаг квантования позиции потока. `None` — не известен: сверки с мостом нет.
    fn position_step(&self) -> Option<f32> {
        None
    }
}

impl NetLink for NetworkHandle {
    fn send(&self, target: NetTarget, channel: Channel, bytes: &[u8]) -> Result<(), NetError> {
        NetworkHandle::send(self, target, channel, bytes)
    }

    fn disconnect(&self, peer: PeerId, reason: &str) -> Result<(), NetError> {
        NetworkHandle::disconnect(self, peer, reason)
    }

    fn poll_events(&self) -> Vec<NetworkEvent> {
        NetworkHandle::poll_events(self)
    }

    fn position_step(&self) -> Option<f32> {
        NetworkHandle::position_step(self)
    }
}

/// Операции над миром, которые мост не может выполнить сам.
pub trait WorldSink {
    /// Режим, свой номер и участники для скриптов (`rve.net.mode()`, `peers()`). Клиент до события
    /// `LocalPeer` своего номера не знает: передаётся `None`.
    fn set_network_state(&mut self, mode: NetMode, local_peer: Option<PeerId>, peers: Vec<PeerId>);
    /// Сетевой id и владелец объекта.
    fn set_object_net(&mut self, object: ObjectHandle, net_id: NetId, owner: Option<PeerId>);
    /// Создаёт корень префаба с явным id. Тяжёлый префаб может вернуть резерв, который станет живым
    /// позже; отказ возвращает причину, мир при этом не меняется.
    fn spawn(
        &mut self,
        world: &mut World,
        prefab: &str,
        options: SpawnOptions,
    ) -> Result<ObjectHandle, String>;
    /// Удаляет поддерево; для ещё не загруженного префаба отменяет spawn. `false` — не удалось.
    fn despawn(&mut self, world: &mut World, root: ObjectHandle) -> bool;
    /// Ставит события в очередь скриптов на следующий update.
    fn queue_events(&mut self, world: &World, events: Vec<NetEvent>);
    /// Число ошибок скриптов на сетевых событиях от каждого удалённого участника с прошлого вызова.
    fn drain_peer_faults(&mut self) -> Vec<(PeerId, u32)>;
}

/// Корень, созданный скриптами на сервере с прошлого шага. Берётся из `WorldChanges::spawned`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpawnedRoot {
    pub handle: ObjectHandle,
    pub prefab: String,
}

/// Настройки моста, общие с runtime и editor.
#[derive(Clone, Copy, Debug)]
pub struct BridgeConfig {
    pub mode: NetMode,
    /// Частота серверных меток; та же, что у `[network].tick_hz` проекта.
    pub tick_hz: u32,
    /// Шаг квантования позиции; тот же, что у `[network].position_step` проекта.
    pub position_step: f32,
    /// Радиус значимости; тот же, что у `[network].interest_radius`. 0 — фильтра нет.
    pub interest_radius: f32,
}

#[derive(Clone, Debug)]
enum Kind {
    /// Объект сцены: id сцены, создан при загрузке.
    Scene,
    /// Ребёнок spawn-корня: адресуется через [`child_net_id`].
    Child,
    /// Корень spawn-объекта с путём префаба.
    Root(String),
}

/// Поток состояний: кому уходят пакеты и по каким объектам считается отправка.
#[derive(Clone, Copy, Debug)]
enum Stream {
    /// Всем участникам без фильтра значимости.
    Everyone,
    /// Серверу от клиента-владельца: только его объекты.
    Owner(PeerId),
    /// Участнику при фильтре: только видимые ему объекты.
    Viewer(PeerId),
}

/// Данные пересчёта значимости на один тик: корни (по глубине), глубины, наблюдатели и принудительно
/// видимые корни каждого участника. Собираются один раз, а не на каждого участника.
struct InterestTable {
    roots: Vec<RootInfo>,
    depths: HashMap<NetId, usize>,
    observers: HashMap<PeerId, Vec<ScenePosition>>,
    forced: HashMap<PeerId, HashSet<NetId>>,
}
struct Replica {
    handle: ObjectHandle,
    kind: Kind,
    authority: NetAuthority,
    owner: Option<PeerId>,
    sync: Option<NetworkTransformComponent>,
    /// Последняя отправленная поза и время отправки (без фильтра значимости).
    last_sent: Option<(Pose, Instant)>,
    samples: VecDeque<Sample>,
    states: StateGenerations,
    /// Корень поддерева: сам объект для корня, корень-предок для ребёнка.
    root: NetId,
    /// Номер появления корня, которому принадлежит объект. 0 — без значимости.
    epoch: u32,
}

impl Replica {
    fn new(
        handle: ObjectHandle,
        kind: Kind,
        owner: Option<PeerId>,
        root: NetId,
        epoch: u32,
        world: &World,
    ) -> Option<Self> {
        let identity = world.network_identity(handle)?;
        Some(Self {
            handle,
            kind,
            authority: identity.authority,
            owner,
            sync: world.network_transform(handle).copied(),
            last_sent: None,
            samples: VecDeque::new(),
            states: StateGenerations::default(),
            root,
            epoch,
        })
    }
}

/// Корень, чей объект ещё загружается. `body` хранит данные spawn до регистрации.
struct PendingSpawn {
    handle: ObjectHandle,
    body: SpawnBody,
    /// Снимок обновил позу после передачи SpawnOptions загрузчику.
    refresh_pose: bool,
}

/// Последнее состояние объекта, которого ещё нет в мире. `seq` — порядок первой буферизации.
/// `epoch` — появление, которому принадлежит состояние: более ранние появления отбрасываются.
#[derive(Clone, Copy, Debug)]
struct PartialState {
    mask: u8,
    pose: Pose,
    seq: u64,
    epoch: u32,
    states: StateGenerations,
}

/// Последний снимок на сервере перед отправкой каждого поля State.
/// Канал State упорядочен, но может обогнать надёжный канал со снимком.
#[derive(Clone, Copy, Debug, Default)]
struct StateGenerations([u64; 3]);

impl StateGenerations {
    fn record(&mut self, mask: u8, generation: u64) {
        for (index, last) in self.0.iter_mut().enumerate() {
            if mask & (1 << index) != 0 {
                *last = generation;
            }
        }
    }

    fn newer_fields(&self, generation: u64) -> u8 {
        let mut mask = 0;
        for (index, last) in self.0.iter().enumerate() {
            if *last >= generation {
                mask |= 1 << index;
            }
        }
        mask
    }
}

/// Объектный RPC, адресат которого ещё не создан. `size` — размер сообщения на проводе.
struct QueuedRpc {
    net: NetId,
    epoch: u32,
    name: String,
    value: ParamValue,
    size: usize,
}

/// Надёжные сообщения одного участника, ждущие места в очереди команд. Порядок внутри участника
/// сохраняется; `bytes` — их суммарный размер.
#[derive(Default)]
struct Backlog {
    messages: VecDeque<(Channel, Vec<u8>)>,
    bytes: usize,
}

#[derive(Clone, Copy, Debug)]
struct FaultWindow {
    start: Instant,
    count: u32,
}

/// Проверяем поток без накопления частей. Обе таблицы ограничены объектами клиента.
struct IncomingSnapshot {
    next: u32,
    unseen: HashSet<NetId>,
    deleted: HashSet<NetId>,
    deadline: Instant,
}

/// Мост сетевого потока и мира. Создаётся один раз на сессию.
pub struct NetworkBridge<L: NetLink> {
    link: L,
    codec: PoseCodec,
    mode: NetMode,
    /// Свой номер; у клиента неизвестен до события `LocalPeer`.
    local_peer: Option<PeerId>,
    clock: Clock,
    replicas: BTreeMap<NetId, Replica>,
    by_handle: HashMap<ObjectHandle, NetId>,
    pending: BTreeMap<NetId, PendingSpawn>,
    buffered: BTreeMap<NetId, PartialState>,
    buffer_seq: u64,
    /// Последний номер появления, снятый с клиента, по сетевому id; `u32::MAX` — удалён насовсем.
    /// Состояния и RPC не старше этого номера не буферизуются.
    removed: HashMap<NetId, u32>,
    removed_order: VecDeque<NetId>,
    /// Spawn вложенного корня, чей родитель ещё загружается: создаётся после его регистрации.
    deferred: Vec<SpawnBody>,
    /// Объекты, снятые до появления в мире (отложенная загрузка): удаляются, как только появятся.
    orphans: Vec<ObjectHandle>,
    /// Объектные RPC к ещё не созданным объектам (клиент), в порядке прихода.
    rpc_queue: VecDeque<QueuedRpc>,
    rpc_bytes: usize,
    /// События RPC, адресаты которых создались; отдаются в ближайшем `receive` или `tick`.
    ready_rpc: Vec<NetEvent>,
    /// Радиус значимости; `None` — фильтр выключен, поведение прежнее.
    interest_radius: Option<f32>,
    /// Следующий номер появления (сервер). Начинается с 1: 0 значит «без фильтра».
    next_epoch: u32,
    /// Сервер: корни, видимые участнику, с номером появления каждого.
    visible: BTreeMap<PeerId, BTreeMap<NetId, u32>>,
    /// Сервер: последняя отправленная поза по паре (участник, объект) при фильтре.
    sent: BTreeMap<(PeerId, NetId), (Pose, Instant)>,
    /// Сервер: участник, с которого начинается обслуживание состояний в следующем тике.
    state_turn: PeerId,
    /// Объекты сцены, удалённые на сервере за сессию (только сервер).
    deleted_scene: BTreeSet<NetId>,
    peers: BTreeSet<PeerId>,
    next_serial: u32,
    faults: HashMap<PeerId, FaultWindow>,
    refusals: u32,
    /// Надёжные сообщения, ждущие очереди команд, по участникам. Сервер ключует номером адресата,
    /// клиент — номером сервера.
    retry: BTreeMap<PeerId, Backlog>,
    /// Когда участнику в последний раз отправлен снимок по его запросу.
    resynced_at: HashMap<PeerId, Instant>,
    /// Сервер — последний сформированный снимок, клиент — последний подтверждённый.
    snapshot_generation: u64,
    /// Номер начатой попытки сохраняется после ошибки, чтобы отклонять повторы.
    attempted_generation: u64,
    incoming: Option<IncomingSnapshot>,
    resync_pending: bool,
    resync_after: Option<Instant>,
    // None — повтор при следующем тике после отказа в отправке Spawn.
    snapshot_retry: HashMap<PeerId, Option<Instant>>,
    invalid_poses: HashSet<NetId>,
}

impl<L: NetLink> NetworkBridge<L> {
    /// Создаёт мост и регистрирует объекты сцены с `network_identity`. Передаёт скриптам режим.
    pub fn attach<S: WorldSink>(
        link: L,
        config: BridgeConfig,
        world: &mut World,
        sink: &mut S,
        now: Instant,
    ) -> Result<Self, NetError> {
        if config.tick_hz == 0 {
            return Err(NetError::Config("tick_hz должен быть больше нуля".into()));
        }
        let codec = PoseCodec::new(config.position_step)?;
        if link
            .position_step()
            .is_some_and(|step| step.to_bits() != config.position_step.to_bits())
        {
            return Err(NetError::Config(
                "шаг квантования позиции моста не совпадает с сетевым потоком".into(),
            ));
        }
        if !config.interest_radius.is_finite() || config.interest_radius < 0.0 {
            return Err(NetError::Config(
                "радиус значимости должен быть конечным и не меньше нуля".into(),
            ));
        }
        let mut bridge = Self {
            link,
            codec,
            mode: config.mode,
            local_peer: (config.mode != NetMode::Client).then_some(SERVER_PEER_ID),
            clock: Clock::new(now, config.tick_hz),
            replicas: BTreeMap::new(),
            by_handle: HashMap::new(),
            pending: BTreeMap::new(),
            buffered: BTreeMap::new(),
            buffer_seq: 0,
            removed: HashMap::new(),
            removed_order: VecDeque::new(),
            deferred: Vec::new(),
            orphans: Vec::new(),
            rpc_queue: VecDeque::new(),
            rpc_bytes: 0,
            ready_rpc: Vec::new(),
            interest_radius: (config.interest_radius > 0.0).then_some(config.interest_radius),
            next_epoch: 1,
            visible: BTreeMap::new(),
            sent: BTreeMap::new(),
            state_turn: SERVER_PEER_ID,
            deleted_scene: BTreeSet::new(),
            peers: BTreeSet::new(),
            next_serial: 1,
            faults: HashMap::new(),
            refusals: 0,
            retry: BTreeMap::new(),
            resynced_at: HashMap::new(),
            snapshot_generation: 0,
            attempted_generation: 0,
            incoming: None,
            resync_pending: false,
            resync_after: None,
            snapshot_retry: HashMap::new(),
            invalid_poses: HashSet::new(),
        };
        let scene: Vec<(NetId, ObjectHandle)> = world
            .objects()
            .iter()
            .filter(|object| object.network_identity.is_some())
            .map(|object| (scene_net_id(&object.id), object.handle))
            .collect();
        for (net, handle) in scene {
            if !bridge.adopt(net, handle, Kind::Scene, None, net, 0, world, sink) {
                return Err(NetError::Config(format!(
                    "сетевой id {:#010x} объекта сцены повторяется",
                    net.get()
                )));
            }
        }
        bridge.sync_state(sink);
        Ok(bridge)
    }

    /// Обрабатывает входящие события сети. Вызывается до скриптов.
    pub fn receive<S: WorldSink>(&mut self, world: &mut World, sink: &mut S, now: Instant) {
        let mut out = Vec::new();
        for event in self.link.poll_events() {
            self.on_event(event, world, sink, now, &mut out);
            // RPC, выпущенные из очереди при регистрации, идут сразу за событием, которое их выпустило.
            out.append(&mut self.ready_rpc);
        }
        if !out.is_empty() {
            sink.queue_events(world, out);
        }
    }

    /// Отправляет запросы скриптов. Запросы берутся из `ScriptHost::drain_network_requests`.
    /// Смены владельца применяются первыми и рассылаются с одним пересчётом видимости, затем идут RPC:
    /// они маршрутизируются уже по новой видимости.
    pub fn apply<S: WorldSink>(
        &mut self,
        requests: Vec<NetRequest>,
        world: &mut World,
        sink: &mut S,
    ) {
        if self.mode == NetMode::Offline {
            return;
        }
        let mut changed = Vec::new();
        for request in &requests {
            if let NetRequest::SetOwner { object, peer } = request
                && let Some(net) = self.set_owner_local(*object, *peer, sink)
            {
                changed.push((net, *peer));
            }
        }
        self.announce_owners(&changed, world);
        let mut out = Vec::new();
        for request in requests {
            match request {
                NetRequest::Send {
                    target,
                    name,
                    value,
                    reliable,
                } => self.route(target, reliable, None, name, value, &mut out),
                NetRequest::ObjectSend {
                    object,
                    name,
                    value,
                    target,
                    reliable,
                } => match self.net_of(object) {
                    Some(net) => {
                        self.route(target, reliable, Some((net, object)), name, value, &mut out)
                    }
                    None => debug!("сообщение объекту без сетевого id отброшено"),
                },
                NetRequest::SetOwner { .. } => {}
            }
        }
        if !out.is_empty() {
            sink.queue_events(world, out);
        }
    }

    /// Шаг сети после скриптов: новые серверные корни, удаления, состояния, интерполяция и
    /// порог ошибок. `spawned` — корни, созданные скриптами с прошлого шага; клиент их игнорирует.
    pub fn tick<S: WorldSink>(
        &mut self,
        world: &mut World,
        sink: &mut S,
        spawned: &[SpawnedRoot],
        now: Instant,
    ) {
        if self.mode == NetMode::Offline {
            // Снятые до потери связи объекты, которые ещё грузятся, удаляются по готовности.
            self.finish_orphans(world, sink);
            return;
        }
        self.flush_retry();
        if self.is_server() {
            for root in spawned {
                self.on_spawned(root, world, sink);
            }
        } else {
            self.finish_pending(world, sink);
            if self
                .incoming
                .as_ref()
                .is_some_and(|snapshot| now >= snapshot.deadline)
            {
                self.invalidate_snapshot();
            }
            // Пока нет полного ответа, не теряем запрос даже при потере конца
            // или отказе сервера из-за задержки предыдущего запроса в сети.
            if self.resync_pending
                && self.incoming.is_none()
                && self.resync_after.is_none_or(|at| now >= at)
                && !self.has_backlog(NetTarget::Server)
            {
                // Одна заявка уже хранится в resync_pending. Не добавляем её
                // копии в backlog и отсчитываем интервал от фактической отправки.
                let result = replication::encode(&Message::ResyncRequest, self.codec)
                    .and_then(|bytes| self.link.send(NetTarget::Server, Channel::Reliable, &bytes));
                if result.is_ok() {
                    self.resync_after = Some(now + RESYNC_INTERVAL);
                }
            }
        }
        self.scan_removed(world);
        if self.is_server() {
            if self.filtering() {
                self.refresh_all(world, true);
            }
            if !self.snapshot_retry.is_empty() {
                let retry: Vec<_> = self
                    .snapshot_retry
                    .iter()
                    .filter_map(|(&peer, &at)| {
                        (at.is_none_or(|due| now >= due) && self.peers.contains(&peer))
                            .then_some(peer)
                    })
                    .collect();
                for peer in retry {
                    self.send_snapshot(peer, world, now);
                }
            }
            self.send_states(world, now);
        } else {
            self.send_owned_states(world, now);
            self.interpolate(world, now);
        }
        if !self.ready_rpc.is_empty() {
            let ready = std::mem::take(&mut self.ready_rpc);
            sink.queue_events(world, ready);
        }
        for (peer, count) in sink.drain_peer_faults() {
            if self.peers.contains(&peer) {
                self.fault(peer, count, now);
            }
        }
    }

    /// Фильтр значимости включён (радиус больше нуля).
    fn filtering(&self) -> bool {
        self.interest_radius.is_some()
    }

    fn is_server(&self) -> bool {
        matches!(self.mode, NetMode::Host | NetMode::Server)
    }

    fn sync_state<S: WorldSink>(&self, sink: &mut S) {
        sink.set_network_state(
            self.mode,
            self.local_peer,
            self.peers.iter().copied().collect(),
        );
    }

    fn on_event<S: WorldSink>(
        &mut self,
        event: NetworkEvent,
        world: &mut World,
        sink: &mut S,
        now: Instant,
        out: &mut Vec<NetEvent>,
    ) {
        match event {
            NetworkEvent::LocalPeer { peer } => {
                if self.mode == NetMode::Client {
                    self.local_peer = Some(peer);
                    self.sync_state(sink);
                }
            }
            NetworkEvent::Connected { peer } => self.on_connected(peer, world, sink, out, now),
            NetworkEvent::Disconnected { peer, reason } => {
                self.on_disconnected(peer, reason, world, sink, out)
            }
            NetworkEvent::Message {
                peer,
                bytes,
                channel,
            } => {
                if self.mode == NetMode::Offline {
                    return;
                }
                let size = bytes.len();
                match replication::decode(&bytes, self.codec) {
                    Ok(message) => self.on_message(peer, message, size, world, sink, now, out),
                    Err(err) => {
                        if !self.is_server() && channel == Channel::Reliable {
                            self.invalidate_snapshot();
                        }
                        warn!("сообщение репликации участника {peer} отброшено: {err}");
                        self.fault(peer, 1, now);
                    }
                }
            }
        }
    }

    fn on_connected<S: WorldSink>(
        &mut self,
        peer: PeerId,
        world: &mut World,
        sink: &mut S,
        out: &mut Vec<NetEvent>,
        now: Instant,
    ) {
        match self.mode {
            NetMode::Offline => {}
            NetMode::Host | NetMode::Server => {
                if peer == SERVER_PEER_ID {
                    return;
                }
                self.peers.insert(peer);
                self.faults.remove(&peer);
                // Снимок строится по видимости, которую участник получает сразу, без отдельных Spawn.
                if self.filtering() {
                    let table = self.interest_table(world);
                    self.refresh_peer(peer, world, &table, false);
                }
                self.send_snapshot(peer, world, now);
                out.push(NetEvent::PeerConnected { peer });
                self.sync_state(sink);
            }
            NetMode::Client => {
                self.peers.insert(peer);
                out.push(NetEvent::PeerConnected { peer });
                self.sync_state(sink);
            }
        }
    }

    fn on_disconnected<S: WorldSink>(
        &mut self,
        peer: PeerId,
        reason: String,
        world: &mut World,
        sink: &mut S,
        out: &mut Vec<NetEvent>,
    ) {
        self.peers.remove(&peer);
        self.faults.remove(&peer);
        self.retry.remove(&peer);
        self.resynced_at.remove(&peer);
        self.snapshot_retry.remove(&peer);
        self.visible.remove(&peer);
        self.sent.retain(|(sent_peer, _), _| *sent_peer != peer);
        out.push(NetEvent::PeerDisconnected { peer, reason });
        if self.mode == NetMode::Client && peer == SERVER_PEER_ID {
            // Сервер ушёл: клиент работает офлайн, объекты остаются последними известными.
            // Загрузки, начатые по Spawn, отменяются: их объекты не должны появиться без регистрации.
            self.mode = NetMode::Offline;
            self.incoming = None;
            self.resync_pending = false;
            self.resync_after = None;
            self.rpc_queue.clear();
            self.rpc_bytes = 0;
            self.deferred.clear();
            self.cancel_pending(world, sink);
        }
        self.sync_state(sink);
    }

    #[allow(clippy::too_many_arguments)]
    fn on_message<S: WorldSink>(
        &mut self,
        peer: PeerId,
        message: Message,
        size: usize,
        world: &mut World,
        sink: &mut S,
        now: Instant,
        out: &mut Vec<NetEvent>,
    ) {
        if self.is_server() {
            if !self.peers.contains(&peer) {
                return;
            }
            match message {
                Message::States { items, .. } => {
                    for item in items {
                        self.on_owner_state(peer, item.object, item.mask, item.pose, world);
                    }
                }
                Message::Rpc {
                    object,
                    name,
                    value,
                    ..
                } => match self.rpc_object(object, world) {
                    Ok(object) => out.push(NetEvent::Message {
                        peer,
                        object,
                        name,
                        value,
                    }),
                    Err(net) => debug!(
                        "RPC участника {peer} адресован неизвестному объекту {:#010x}",
                        net.get()
                    ),
                },
                Message::ResyncRequest => self.on_resync(peer, world, now),
                Message::Spawn(_)
                | Message::Despawn(_)
                | Message::SceneDeleted(_)
                | Message::SetOwner { .. }
                | Message::Leave { .. }
                | Message::Snapshot(..)
                | Message::SnapshotEnd(..) => {
                    warn!("участник {peer} прислал серверное сообщение репликации");
                    self.fault(peer, 1, now);
                }
            }
        } else {
            if peer != SERVER_PEER_ID {
                return;
            }
            match message {
                Message::Spawn(body) => self.on_spawn_message(body, world, sink),
                Message::Despawn(net) => self.on_despawn(net, world, sink),
                Message::SceneDeleted(objects) => {
                    for net in objects {
                        self.on_despawn(net, world, sink);
                    }
                }
                Message::SetOwner { object, owner } => {
                    self.on_set_owner(object, owner, world, sink)
                }
                Message::Leave { root, epoch } => self.on_leave(root, epoch, world, sink),
                Message::States {
                    tick,
                    generation,
                    items,
                } => {
                    if generation < self.snapshot_generation
                        || (self.incoming.is_some() && generation < self.attempted_generation)
                    {
                        return;
                    }
                    self.clock.observe(tick, now);
                    self.clock.last_tick = tick;
                    for item in items {
                        self.on_state(item, tick, generation, world);
                    }
                }
                Message::Rpc {
                    object,
                    epoch,
                    name,
                    value,
                } => match object {
                    None => out.push(NetEvent::Message {
                        peer: SERVER_PEER_ID,
                        object: None,
                        name,
                        value,
                    }),
                    Some(net) => self.on_object_rpc(net, epoch, name, value, size, world, out),
                },
                Message::Snapshot(generation, index, items) => {
                    if generation <= self.snapshot_generation {
                        return;
                    }
                    // Надёжный канал упорядочен. Новая первая часть заменяет
                    // незавершённую попытку, даже если её номер был повреждён.
                    if generation != self.attempted_generation {
                        self.attempted_generation = generation;
                        if index != 0 {
                            self.invalidate_snapshot();
                            return;
                        }
                        let unseen = self
                            .replicas
                            .iter()
                            .filter_map(|(id, r)| (!matches!(r.kind, Kind::Scene)).then_some(*id))
                            .chain(self.pending.keys().copied())
                            .chain(self.deferred.iter().map(|b| b.root))
                            .collect();
                        self.incoming = Some(IncomingSnapshot {
                            next: 0,
                            unseen,
                            deleted: HashSet::new(),
                            deadline: now + RESYNC_INTERVAL,
                        });
                    }
                    let Some(snapshot) = self.incoming.as_mut() else {
                        self.invalidate_snapshot();
                        return;
                    };
                    if index != snapshot.next || index == u32::MAX {
                        self.invalidate_snapshot();
                        return;
                    }
                    snapshot.next += 1;
                    snapshot.deadline = now + RESYNC_INTERVAL;
                    for item in items {
                        if self.incoming.is_none() {
                            break;
                        }
                        self.on_snapshot_item(item, generation, world, sink);
                    }
                }
                Message::SnapshotEnd(generation, count) => {
                    if generation <= self.snapshot_generation {
                        return;
                    }
                    let Some(snapshot) = self.incoming.as_ref() else {
                        self.invalidate_snapshot();
                        return;
                    };
                    if generation != self.attempted_generation {
                        // Чужой конец не подтверждает и не завершает текущую попытку.
                        return;
                    }
                    if snapshot.next != count {
                        self.invalidate_snapshot();
                    } else if let Some(snapshot) = self.incoming.take() {
                        self.snapshot_generation = generation;
                        self.resync_pending = false;
                        self.finish_snapshot(snapshot, world, sink);
                    }
                }
                Message::ResyncRequest => self.fault(peer, 1, now),
            }
        }
    }

    /// Серверу пришло состояние: принимаем только от владельца объекта с authority=owner.
    fn on_owner_state(
        &mut self,
        from: PeerId,
        object: NetId,
        mask: u8,
        pose: Pose,
        world: &mut World,
    ) {
        let Some(replica) = self.replicas.get(&object) else {
            return;
        };
        if replica.authority != NetAuthority::Owner || replica.owner != Some(from) {
            return;
        }
        let Some(sync) = replica.sync else {
            return;
        };
        let mask = mask & sync_mask(&sync);
        apply_pose(world, replica.handle, pose, mask);
    }

    fn on_state(&mut self, item: StateItem, tick: u32, generation: u64, world: &mut World) {
        let StateItem {
            object,
            epoch,
            mask,
            pose,
        } = item;
        if let Some(replica) = self.replicas.get_mut(&object) {
            // Состояние другого появления: прошлое уже снято, будущее придёт вместе со своим Spawn.
            if replica.epoch != epoch || owned_by(replica, self.local_peer) {
                return;
            }
            let Some(sync) = replica.sync else {
                return;
            };
            let mask = mask & sync_mask(&sync);
            if mask == 0 {
                return;
            }
            let base = match replica.samples.back() {
                Some(last) => last.pose,
                None => match world.local_pose(replica.handle) {
                    Some(local) => Pose::from_local(local),
                    None => return,
                },
            };
            let sample = Sample {
                time: self.clock.tick_secs(tick),
                pose: base.merged(pose, mask),
            };
            replica.states.record(mask, generation);
            push_sample(&mut replica.samples, sample, sync.snap_distance);
        } else if self
            .waiting_owner(object)
            .is_none_or(|(known, _)| known == epoch)
        {
            self.buffer(object, epoch, mask, pose, generation);
        }
    }

    /// Сохраняет последнее состояние для объекта, которого ещё нет в мире. Состояния снятых
    /// появлений не буферизуются; более новое появление заменяет прошлое. При переполнении уходит
    /// состояние, буферизованное раньше всех.
    fn buffer(&mut self, object: NetId, epoch: u32, mask: u8, pose: Pose, generation: u64) {
        if self.removed.get(&object).is_some_and(|last| *last >= epoch) {
            return;
        }
        if let Some(entry) = self.buffered.get_mut(&object) {
            if entry.epoch > epoch {
                return;
            }
            if entry.epoch < epoch {
                entry.epoch = epoch;
                entry.mask = 0;
                entry.states = StateGenerations::default();
            }
            entry.states.record(mask, generation);
            entry.pose = entry.pose.merged(pose, mask);
            entry.mask |= mask;
            return;
        }
        let mut states = StateGenerations::default();
        states.record(mask, generation);
        self.buffer_seq += 1;
        self.buffered.insert(
            object,
            PartialState {
                mask,
                pose,
                seq: self.buffer_seq,
                states,
                epoch,
            },
        );
        if self.buffered.len() > BUFFER_LIMIT {
            let oldest = self
                .buffered
                .iter()
                .min_by_key(|(_, state)| state.seq)
                .map(|(net, _)| *net);
            if let Some(oldest) = oldest {
                self.buffered.remove(&oldest);
            }
        }
    }

    /// Запоминает удалённый насовсем сетевой id.
    fn remember_removed(&mut self, net: NetId) {
        self.remember_removed_epoch(net, u32::MAX);
    }

    /// Запоминает снятое появление: состояния и RPC не старше него не принимаются. Старейшие
    /// записи вытесняются по порядку добавления.
    fn remember_removed_epoch(&mut self, net: NetId, epoch: u32) {
        if let Some(last) = self.removed.get_mut(&net) {
            *last = (*last).max(epoch);
            return;
        }
        self.removed.insert(net, epoch);
        self.removed_order.push_back(net);
        if self.removed_order.len() > REMOVED_LIMIT
            && let Some(oldest) = self.removed_order.pop_front()
        {
            self.removed.remove(&oldest);
        }
    }

    fn on_spawn_message<S: WorldSink>(&mut self, body: SpawnBody, world: &mut World, sink: &mut S) {
        // Повтор того же появления (из снимка) или устаревший Spawn: создание не нужно, счётчик
        // отказов его не трогает.
        if let Some(epoch) = self.known_epoch(body.root)
            && epoch >= body.epoch
        {
            return;
        }
        // Старое появление ещё зарегистрировано: снимаем его, прежде чем создавать новое.
        if let Some(old) = self.known_epoch(body.root) {
            self.remove_temporarily(body.root, old, world, sink);
        }
        if let Err(reason) = self.try_spawn(body, world, sink) {
            self.refusals += 1;
            warn!("клиент не создал сетевой объект: {reason}");
            self.invalidate_snapshot();
            if self.refusals >= 2 {
                let _ = self.link.disconnect(SERVER_PEER_ID, SPAWN_REASON);
            }
        }
    }

    fn try_spawn<S: WorldSink>(
        &mut self,
        body: SpawnBody,
        world: &mut World,
        sink: &mut S,
    ) -> Result<(), String> {
        let parent = match body.parent {
            Some(parent) => match self.replicas.get(&parent) {
                Some(replica) => Some(replica.handle),
                // Родитель ещё загружается: вложенный корень ждёт его регистрации.
                None if self.awaits(parent) => {
                    // Повтор того же корня (снимок, resync) заменяет отложенный только более новым появлением.
                    match self
                        .deferred
                        .iter_mut()
                        .find(|waiting| waiting.root == body.root)
                    {
                        Some(waiting) if waiting.epoch < body.epoch => *waiting = body,
                        Some(_) => {}
                        None => self.deferred.push(body),
                    }
                    return Ok(());
                }
                // Потерянного родителя и его потомков восстановит новый снимок.
                // Загрузчик не вызывался, счётчик его отказов не меняем.
                None if self.resync_pending => {
                    self.invalidate_snapshot();
                    return Ok(());
                }
                None => return Err("родитель не найден".to_owned()),
            },
            None => None,
        };
        let options = SpawnOptions {
            id: Some(body.id.clone()),
            parent,
            position: Some(body.pose.position),
            rotation_deg: Some(body.pose.rotation_yxz_degrees()),
            scale: Some(body.pose.scale),
            name: None,
        };
        let handle = sink.spawn(world, &body.prefab, options)?;
        self.refusals = 0;
        if world.is_alive(handle) {
            self.register_spawn(handle, body, world, sink);
        } else {
            self.pending.insert(
                body.root,
                PendingSpawn {
                    handle,
                    body,
                    refresh_pose: false,
                },
            );
        }
        Ok(())
    }

    /// Регистрирует живой корень и его детей. Дети из `body.children` получают владельцев и позы;
    /// сетевые дети, которых сервер уже не держит, удаляются.
    fn register_spawn<S: WorldSink>(
        &mut self,
        handle: ObjectHandle,
        body: SpawnBody,
        world: &mut World,
        sink: &mut S,
    ) {
        let root = body.root;
        self.adopt(
            root,
            handle,
            Kind::Root(body.prefab.clone()),
            body.owner,
            root,
            body.epoch,
            world,
            sink,
        );
        self.adopt_children(
            root,
            body.epoch,
            handle,
            Some(&body.children),
            body.children_complete,
            world,
            sink,
        );
    }

    /// Регистрирует объект: корень или ребёнок. Возвращает `false`, если id уже занят.
    #[allow(clippy::too_many_arguments)]
    fn adopt<S: WorldSink>(
        &mut self,
        net: NetId,
        handle: ObjectHandle,
        kind: Kind,
        owner: Option<PeerId>,
        root: NetId,
        epoch: u32,
        world: &World,
        sink: &mut S,
    ) -> bool {
        if self.replicas.contains_key(&net) || self.by_handle.contains_key(&handle) {
            return false;
        }
        let Some(replica) = Replica::new(handle, kind, owner, root, epoch, world) else {
            return false;
        };
        self.replicas.insert(net, replica);
        self.by_handle.insert(handle, net);
        sink.set_object_net(handle, net, owner);
        self.release_rpc(net, epoch, handle);
        true
    }

    /// Регистрирует детей живого spawn-корня и применяет к новым объектам буферизованные позы.
    /// `children` — дети из Spawn на клиенте: сетевой ребёнок вне списка уже удалён сервером.
    /// `None` — сервер регистрирует всех живых детей. `complete` — список полный: сетевой ребёнок вне
    /// списка удаляется только тогда; обрезанный список детей не удаляет.
    #[allow(clippy::too_many_arguments)]
    fn adopt_children<S: WorldSink>(
        &mut self,
        root: NetId,
        epoch: u32,
        handle: ObjectHandle,
        children: Option<&[ChildBody]>,
        complete: bool,
        world: &mut World,
        sink: &mut S,
    ) {
        let Some(root_id) = world.object(handle).map(|object| object.id.clone()) else {
            return;
        };
        let prefix = format!("{root_id}.");
        let mut registered = vec![root];
        let mut stale = Vec::new();
        for child in world.subtree(&[handle]) {
            if child == handle || world.network_identity(child).is_none() {
                continue;
            }
            let Some(relative) = world
                .object(child)
                .and_then(|object| object.id.strip_prefix(&prefix).map(str::to_owned))
            else {
                continue;
            };
            let net = child_net_id(root, &relative);
            let body = children.and_then(|list| list.iter().find(|body| body.object == net));
            if children.is_some() && body.is_none() && complete {
                // Сервер удалил этого ребёнка: в мире он остался от префаба, но не появляется.
                stale.push(child);
                continue;
            }
            let owner = body.and_then(|body| body.owner);
            if self.adopt(net, child, Kind::Child, owner, root, epoch, world, sink) {
                registered.push(net);
            } else {
                error!("сетевой id ребёнка {relative:?} совпадает с другим объектом");
            }
        }
        for child in stale {
            sink.despawn(world, child);
        }
        for body in children.unwrap_or_default() {
            if self.replicas.contains_key(&body.object) {
                self.teleport(body.object, body.pose, body.mask, world);
            }
        }
        for net in registered {
            if let Some(partial) = self.buffered.remove(&net)
                && partial.epoch == epoch
            {
                if let Some(replica) = self.replicas.get_mut(&net) {
                    replica.states = partial.states;
                }
                self.teleport(net, partial.pose, partial.mask, world);
            }
        }
    }

    /// Ждёт ли регистрации объект: корень или ребёнок ещё загружаемого корня.
    fn awaits(&self, net: NetId) -> bool {
        self.pending
            .values()
            .map(|p| &p.body)
            .chain(&self.deferred)
            .any(|body| body.root == net || body.children.iter().any(|child| child.object == net))
    }

    /// И корень, и дети получают владельца до завершения загрузки.
    fn waiting_owner(&mut self, net: NetId) -> Option<(u32, &mut Option<PeerId>)> {
        for body in self
            .pending
            .values_mut()
            .map(|p| &mut p.body)
            .chain(&mut self.deferred)
        {
            if body.root == net {
                return Some((body.epoch, &mut body.owner));
            }
            if let Some(child) = body.children.iter_mut().find(|c| c.object == net) {
                return Some((body.epoch, &mut child.owner));
            }
        }
        None
    }

    /// Номер появления корня, если он известен: зарегистрирован или ждёт загрузки.
    fn known_epoch(&self, root: NetId) -> Option<u32> {
        self.replicas
            .get(&root)
            .map(|replica| replica.epoch)
            .or_else(|| self.pending.get(&root).map(|pending| pending.body.epoch))
    }

    /// Отменяет загрузки корней, ещё не зарегистрированных. Объект, который не удаётся снять, станет
    /// снятым сиротой: его удалит [`Self::finish_orphans`].
    fn cancel_pending<S: WorldSink>(&mut self, world: &mut World, sink: &mut S) {
        for (net, pending) in std::mem::take(&mut self.pending) {
            if !sink.despawn(world, pending.handle) {
                if world.is_reserved(pending.handle) {
                    self.orphans.push(pending.handle);
                } else {
                    warn!("загрузка сетевого объекта {:#010x} не отменена", net.get());
                }
            }
        }
    }

    fn finish_pending<S: WorldSink>(&mut self, world: &mut World, sink: &mut S) {
        let ready: Vec<NetId> = self
            .pending
            .iter()
            .filter(|(_, pending)| world.is_alive(pending.handle))
            .map(|(net, _)| *net)
            .collect();
        for net in ready {
            let Some(pending) = self.pending.remove(&net) else {
                continue;
            };
            if pending.refresh_pose {
                apply_pose(
                    world,
                    pending.handle,
                    pending.body.pose,
                    replication::MASK_ALL,
                );
            }
            self.register_spawn(pending.handle, pending.body, world, sink);
        }
        let cancelled: Vec<NetId> = self
            .pending
            .iter()
            .filter(|(_, pending)| !world.is_reserved(pending.handle))
            .map(|(net, _)| *net)
            .collect();
        for net in cancelled {
            self.pending.remove(&net);
            warn!("загрузка сетевого объекта {:#010x} отменена", net.get());
        }
        self.finish_orphans(world, sink);
        // Вложенные корни ждут регистрации родителя: создаются, как только он появился.
        for body in std::mem::take(&mut self.deferred) {
            let Some(parent) = body.parent else {
                continue;
            };
            if self.replicas.contains_key(&parent) {
                self.on_spawn_message(body, world, sink);
            } else if self.awaits(parent) {
                self.deferred.push(body);
            } else {
                warn!(
                    "отложенный сетевой объект {:#010x} отброшен: родитель снят",
                    body.root.get()
                );
            }
        }
    }

    /// Удаляет объекты, снятые до их появления в мире. Объект, который ещё загружается, остаётся.
    fn finish_orphans<S: WorldSink>(&mut self, world: &mut World, sink: &mut S) {
        for handle in std::mem::take(&mut self.orphans) {
            if world.is_alive(handle) {
                if !sink.despawn(world, handle) {
                    warn!("снятый сетевой объект не удалён");
                }
            } else if world.is_reserved(handle) {
                self.orphans.push(handle);
            }
        }
    }

    fn on_despawn<S: WorldSink>(&mut self, net: NetId, world: &mut World, sink: &mut S) {
        self.remember_removed(net);
        self.buffered.remove(&net);
        self.deferred.retain(|body| body.root != net);
        self.drop_rpc(|queued| queued.net == net);
        if let Some(pending) = self.pending.remove(&net) {
            sink.despawn(world, pending.handle);
            return;
        }
        if let Some(replica) = self.replicas.get(&net) {
            let handle = replica.handle;
            sink.despawn(world, handle);
        }
    }

    fn on_set_owner<S: WorldSink>(
        &mut self,
        object: NetId,
        owner: Option<PeerId>,
        world: &mut World,
        sink: &mut S,
    ) {
        if let Some(replica) = self.replicas.get_mut(&object) {
            let was_local = owned_by(replica, self.local_peer);
            replica.owner = owner;
            // Не отправлять серверу отстающую интерполированную позу при передаче владения.
            if !was_local
                && owned_by(replica, self.local_peer)
                && let Some(sync) = replica.sync
                && let Some(latest) = replica.samples.back()
            {
                apply_pose(world, replica.handle, latest.pose, sync_mask(&sync));
                replica.samples.clear();
            }
            sink.set_object_net(replica.handle, object, owner);
        } else if let Some((_, waiting)) = self.waiting_owner(object) {
            *waiting = owner;
        }
    }

    fn on_snapshot_item<S: WorldSink>(
        &mut self,
        item: SnapItem,
        generation: u64,
        world: &mut World,
        sink: &mut S,
    ) {
        match item {
            SnapItem::Spawn(body) => {
                if let Some(snapshot) = self.incoming.as_mut() {
                    snapshot.unseen.remove(&body.root);
                }
                // Spawn уже содержит позу снимка. До Object может пройти целый
                // шаг, в котором новый владелец отправит её обратно серверу.
                for net in std::iter::once(body.root).chain(body.children.iter().map(|c| c.object))
                {
                    if let Some(state) = self.buffered.get_mut(&net)
                        && state.epoch == body.epoch
                    {
                        state.mask &= state.states.newer_fields(generation);
                        if state.mask == 0 {
                            self.buffered.remove(&net);
                        }
                    }
                }
                if let Some(pending) = self.pending.get_mut(&body.root)
                    && pending.body.epoch == body.epoch
                {
                    pending.body = body;
                    pending.refresh_pose = true;
                } else if let Some(waiting) = self
                    .deferred
                    .iter_mut()
                    .find(|b| b.root == body.root && b.epoch == body.epoch)
                {
                    *waiting = body;
                } else {
                    self.on_spawn_message(body, world, sink);
                }
            }
            SnapItem::Object {
                object,
                epoch,
                owner,
                mask,
                pose,
            } => {
                if let Some(snapshot) = self.incoming.as_mut() {
                    snapshot.unseen.remove(&object);
                }
                if let Some(replica) = self.replicas.get_mut(&object) {
                    if replica.epoch != epoch {
                        return;
                    }
                    let was_local = owned_by(replica, self.local_peer);
                    if replica.owner != owner {
                        replica.owner = owner;
                        sink.set_object_net(replica.handle, object, owner);
                    }
                    if !was_local || !owned_by(replica, self.local_peer) {
                        let mask = replica.sync.map_or(0, |sync| mask & sync_mask(&sync));
                        let newer = replica.states.newer_fields(generation);
                        // При регистрации буфер уже применён к миру. Во время
                        // интерполяции последняя дельта ещё может быть в samples.
                        let (pose, mask) = match replica.samples.back() {
                            Some(last) => (pose.merged(last.pose, newer), mask | newer),
                            None => (pose, mask & !newer),
                        };
                        self.teleport(object, pose, mask, world);
                    }
                } else {
                    if let Some((waiting_epoch, waiting)) = self.waiting_owner(object) {
                        if waiting_epoch != epoch {
                            return;
                        }
                        *waiting = owner;
                    }
                    let newer = self
                        .buffered
                        .get(&object)
                        .filter(|entry| entry.epoch == epoch)
                        .map_or(0, |entry| entry.states.newer_fields(generation));
                    // Сам снимок не является дельтой и не повышает её поколение.
                    self.buffer(object, epoch, mask & !newer, pose, 0);
                }
            }
            SnapItem::Deleted(object) => {
                if self.replicas.contains_key(&object)
                    && let Some(snapshot) = self.incoming.as_mut()
                {
                    snapshot.deleted.insert(object);
                }
            }
        }
    }

    fn invalidate_snapshot(&mut self) {
        self.incoming = None;
        self.resync_pending = true;
    }

    /// Удаления и выход из зоны допустимы лишь после всех частей одного поколения.
    fn finish_snapshot<S: WorldSink>(
        &mut self,
        snapshot: IncomingSnapshot,
        world: &mut World,
        sink: &mut S,
    ) {
        for net in snapshot.deleted {
            self.on_despawn(net, world, sink);
        }
        for &net in &snapshot.unseen {
            if let Some(epoch) = self.known_epoch(net) {
                self.remove_temporarily(net, epoch, world, sink);
            }
        }
        self.deferred
            .retain(|body| !snapshot.unseen.contains(&body.root));
    }

    /// Клиент: сервер снял появление корня `root` (`Leave`). Поддерево снимается временно.
    fn on_leave<S: WorldSink>(&mut self, root: NetId, epoch: u32, world: &mut World, sink: &mut S) {
        // Вложенный корень, ждущий родителя, тоже снят: иначе он появится после загрузки родителя.
        self.deferred
            .retain(|body| body.root != root || body.epoch > epoch);
        if self.known_epoch(root).is_some_and(|known| known <= epoch) {
            self.remove_temporarily(root, epoch, world, sink);
        }
        self.remember_removed_epoch(root, epoch);
        self.drop_rpc(|queued| queued.net == root && queued.epoch <= epoch);
    }

    /// Временно снимает поддерево корня `root` с клиента: объекты уходят из реестров, буферов и
    /// очереди RPC сразу, мир удаляет их через `sink`. Номер появления запоминается, поэтому
    /// запоздавшие сообщения этого появления не буферизуются. `epoch` — номер появления корня,
    /// используется, если корень ещё не зарегистрирован.
    fn remove_temporarily<S: WorldSink>(
        &mut self,
        root: NetId,
        epoch: u32,
        world: &mut World,
        sink: &mut S,
    ) {
        let root_handle = self
            .replicas
            .get(&root)
            .map(|replica| replica.handle)
            .or_else(|| self.pending.get(&root).map(|pending| pending.handle));
        let Some(root_handle) = root_handle else {
            self.remember_removed_epoch(root, epoch);
            return;
        };
        let subtree: HashSet<ObjectHandle> = if world.is_alive(root_handle) {
            world.subtree(&[root_handle]).into_iter().collect()
        } else {
            HashSet::from([root_handle])
        };
        let mut nets: Vec<(NetId, u32)> = Vec::new();
        for handle in &subtree {
            if let Some(net) = self.by_handle.get(handle)
                && let Some(replica) = self.replicas.get(net)
            {
                nets.push((*net, replica.epoch));
            }
        }
        for (net, pending) in &self.pending {
            if subtree.contains(&pending.handle) {
                nets.push((*net, pending.body.epoch));
            }
        }
        if let Some(pending) = self.pending.get(&root) {
            nets.extend(
                pending
                    .body
                    .children
                    .iter()
                    .map(|child| (child.object, pending.body.epoch)),
            );
        }
        nets.push((root, epoch));
        for (net, net_epoch) in nets {
            self.replicas.remove(&net);
            self.pending.remove(&net);
            self.buffered.remove(&net);
            self.remember_removed_epoch(net, net_epoch);
            self.drop_rpc(|queued| queued.net == net && queued.epoch <= net_epoch);
        }
        self.by_handle.retain(|handle, _| !subtree.contains(handle));
        self.deferred.retain(|body| body.root != root);
        if !sink.despawn(world, root_handle) && world.is_reserved(root_handle) {
            self.orphans.push(root_handle);
        } else if world.is_alive(root_handle) {
            warn!("снятый сетевой объект {:#010x} не удалён", root.get());
        }
    }

    /// Меняет владельца объекта сервера. Возвращает его сетевой id, если смена состоялась: рассылает её
    /// [`Self::announce_owners`] после всех смен в шаге.
    fn set_owner_local<S: WorldSink>(
        &mut self,
        object: ObjectHandle,
        peer: PeerId,
        sink: &mut S,
    ) -> Option<NetId> {
        if !self.is_server() {
            warn!("set_net_owner вызван не на сервере и проигнорирован");
            return None;
        }
        let Some(net) = self.net_of(object) else {
            debug!("set_net_owner для объекта без сетевого id проигнорирован");
            return None;
        };
        if let Some(replica) = self.replicas.get_mut(&net) {
            replica.owner = Some(peer);
            sink.set_object_net(replica.handle, net, Some(peer));
        }
        Some(net)
    }

    /// Рассылает смены владельца. Видимость пересчитывается один раз для всех смен: новый владелец мог
    /// войти в зону, а старый выйти. `SetOwner` получают только участники, которые видят объект.
    fn announce_owners(&mut self, changed: &[(NetId, PeerId)], world: &World) {
        if changed.is_empty() {
            return;
        }
        if !self.filtering() {
            for (net, peer) in changed {
                self.transmit(
                    NetTarget::All,
                    Channel::Reliable,
                    &Message::SetOwner {
                        object: *net,
                        owner: Some(*peer),
                    },
                );
            }
            return;
        }
        self.refresh_all(world, true);
        for (net, peer) in changed {
            let viewers: Vec<PeerId> = self
                .peers
                .iter()
                .copied()
                .filter(|viewer| self.view(*viewer, *net).is_some())
                .collect();
            for viewer in viewers {
                self.transmit(
                    NetTarget::Peer(viewer),
                    Channel::Reliable,
                    &Message::SetOwner {
                        object: *net,
                        owner: Some(*peer),
                    },
                );
            }
        }
    }

    /// Отправляет RPC: локально (для серверных адресатов) и по сети. Клиент шлёт всё серверу.
    fn route(
        &mut self,
        target: NetTarget,
        reliable: bool,
        object: Option<(NetId, ObjectHandle)>,
        name: String,
        value: ParamValue,
        out: &mut Vec<NetEvent>,
    ) {
        let channel = if reliable {
            Channel::Rpc
        } else {
            Channel::Unreliable
        };
        if self.is_server()
            && self.filtering()
            && let Some((net, handle)) = object
        {
            self.route_object_filtered(target, channel, net, handle, name, value, out);
            return;
        }
        let message = Message::Rpc {
            object: object.map(|(net, _)| net),
            epoch: 0,
            name,
            value,
        };
        let bytes = match replication::encode(&message, self.codec) {
            Ok(bytes) => bytes,
            Err(err) => {
                warn!("RPC не отправлен: {err}");
                return;
            }
        };
        if !self.is_server() {
            self.send_bytes(NetTarget::Server, channel, bytes);
            return;
        }
        // Сервер всегда имеет номер SERVER_PEER_ID: локальный адресат — он сам.
        let local = matches!(target, NetTarget::All | NetTarget::Server)
            || target == NetTarget::Peer(SERVER_PEER_ID);
        let Message::Rpc { name, value, .. } = message else {
            return;
        };
        if local {
            out.push(NetEvent::Message {
                peer: SERVER_PEER_ID,
                object: object.map(|(_, handle)| handle),
                name,
                value,
            });
        }
        match target {
            NetTarget::All => self.send_bytes(NetTarget::All, channel, bytes),
            NetTarget::Peer(peer) if peer != SERVER_PEER_ID => {
                self.send_bytes(NetTarget::Peer(peer), channel, bytes)
            }
            _ => {}
        }
    }

    /// Объектный RPC сервера при фильтре: локально и участникам, которые видят объект, с номером
    /// его появления у каждого участника.
    #[allow(clippy::too_many_arguments)]
    fn route_object_filtered(
        &mut self,
        target: NetTarget,
        channel: Channel,
        net: NetId,
        handle: ObjectHandle,
        name: String,
        value: ParamValue,
        out: &mut Vec<NetEvent>,
    ) {
        let recipients: Vec<PeerId> = match target {
            NetTarget::All => self.peers.iter().copied().collect(),
            NetTarget::Peer(peer) if peer != SERVER_PEER_ID => vec![peer],
            _ => Vec::new(),
        };
        for peer in recipients {
            let Some(epoch) = self.view(peer, net) else {
                continue;
            };
            let message = Message::Rpc {
                object: Some(net),
                epoch,
                name: name.clone(),
                value: value.clone(),
            };
            match replication::encode(&message, self.codec) {
                Ok(bytes) => self.send_bytes(NetTarget::Peer(peer), channel, bytes),
                Err(err) => warn!("RPC не отправлен: {err}"),
            }
        }
        // Сервер всегда имеет номер SERVER_PEER_ID: локальный адресат — он сам.
        let local = matches!(target, NetTarget::All | NetTarget::Server)
            || target == NetTarget::Peer(SERVER_PEER_ID);
        if local {
            out.push(NetEvent::Message {
                peer: SERVER_PEER_ID,
                object: Some(handle),
                name,
                value,
            });
        }
    }

    /// Номер появления объекта у участника; `None` — объект ему не виден.
    fn view(&self, peer: PeerId, net: NetId) -> Option<u32> {
        let replica = self.replicas.get(&net)?;
        if !self.filtering() || matches!(replica.kind, Kind::Scene) {
            return Some(0);
        }
        self.visible.get(&peer)?.get(&replica.root).copied()
    }

    /// Корень-предок spawn-корня `net`: ближайший сетевой объект выше по дереву мира. Объект сцены
    /// и отсутствие предка дают `None`: такой корень не зависит от видимости другого.
    fn parent_root(&self, net: NetId, world: &World) -> Option<NetId> {
        let replica = self.replicas.get(&net)?;
        let mut cursor = world
            .object(replica.handle)
            .and_then(|object| object.parent);
        while let Some(handle) = cursor {
            if let Some(ancestor) = self.by_handle.get(&handle) {
                let found = self.replicas.get(ancestor)?;
                return match found.kind {
                    Kind::Scene => None,
                    Kind::Root(_) | Kind::Child => Some(found.root),
                };
            }
            cursor = world.object(handle).and_then(|object| object.parent);
        }
        None
    }

    /// Current authoritative positions for local server streaming. This
    /// includes owned children even without interest filtering or physics.
    pub fn terrain_observers<'a>(
        &'a self,
        world: &'a World,
    ) -> impl Iterator<Item = (PeerId, engine_scene::WorldPosition)> + 'a {
        self.replicas.values().filter_map(move |replica| {
            let owner = replica.owner?;
            if !self.is_server()
                || !self.peers.contains(&owner)
                || world.active_in_hierarchy(replica.handle) != Some(true)
            {
                return None;
            }
            Some((owner, world.current_exact_world_position(replica.handle)?))
        })
    }

    /// Собирает данные значимости за один проход: мировые позиции объектов, корни с предками и
    /// глубиной, наблюдателей и принудительно видимые корни каждого участника.
    fn interest_table(&self, world: &World) -> InterestTable {
        let positions: HashMap<NetId, ScenePosition> = self
            .replicas
            .iter()
            .filter_map(|(net, replica)| {
                Some((
                    *net,
                    world
                        .current_exact_world_position(replica.handle)
                        .map(ScenePosition::from)
                        .or_else(|| world.world_position(replica.handle).map(Into::into))?,
                ))
            })
            .collect();
        let parents: HashMap<NetId, Option<NetId>> = self
            .replicas
            .iter()
            .filter(|(_, replica)| matches!(replica.kind, Kind::Root(_)))
            .map(|(net, _)| (*net, self.parent_root(*net, world)))
            .collect();
        let mut observers: HashMap<PeerId, Vec<ScenePosition>> = HashMap::new();
        for (net, replica) in &self.replicas {
            if let (Some(owner), Some(position)) = (replica.owner, positions.get(net)) {
                observers.entry(owner).or_default().push(*position);
            }
        }
        let mut forced: HashMap<PeerId, HashSet<NetId>> = HashMap::new();
        for replica in self
            .replicas
            .values()
            .filter(|replica| replica.owner.is_some() && !matches!(replica.kind, Kind::Scene))
        {
            let Some(owner) = replica.owner else {
                continue;
            };
            let set = forced.entry(owner).or_default();
            let mut cursor = Some(replica.root);
            while let Some(net) = cursor {
                if !set.insert(net) {
                    break;
                }
                cursor = parents.get(&net).copied().flatten();
            }
        }
        let mut roots: Vec<RootInfo> = self
            .replicas
            .iter()
            .filter(|(_, replica)| matches!(replica.kind, Kind::Root(_)))
            .filter_map(|(net, replica)| {
                Some(RootInfo {
                    net: *net,
                    position: *positions.get(net)?,
                    always: world
                        .network_identity(replica.handle)
                        .is_some_and(|identity| identity.always_relevant),
                    parent: parents.get(net).copied().flatten(),
                    depth: tree_depth(world, replica.handle),
                })
            })
            .collect();
        roots.sort_by_key(|root| root.depth);
        let depths = roots.iter().map(|root| (root.net, root.depth)).collect();
        InterestTable {
            roots,
            depths,
            observers,
            forced,
        }
    }

    /// Пересчёт значимости для всех участников. `emit` — отправлять ли Spawn и Leave сразу.
    /// Фильтр выключен или участников нет — ничего не делает.
    fn refresh_all(&mut self, world: &World, emit: bool) {
        if !self.filtering() || self.peers.is_empty() {
            return;
        }
        let table = self.interest_table(world);
        let peers: Vec<PeerId> = self.peers.iter().copied().collect();
        for peer in peers {
            self.refresh_peer(peer, world, &table, emit);
        }
    }

    /// Пересчёт значимости одного участника: решает [`interest::visible_roots`] по его наблюдателям,
    /// затем рассылает Leave (глубокие раньше) и Spawn (предки раньше) при переходах.
    fn refresh_peer(&mut self, peer: PeerId, world: &World, table: &InterestTable, emit: bool) {
        let Some(radius) = self.interest_radius else {
            return;
        };
        let observers = table.observers.get(&peer).map_or(&[][..], Vec::as_slice);
        let no_forced = HashSet::new();
        let forced = table.forced.get(&peer).unwrap_or(&no_forced);
        let depth_of = |net: &NetId| table.depths.get(net).copied().unwrap_or(0);

        let previous = self.visible.get(&peer).cloned().unwrap_or_default();
        let shown = interest::visible_roots(radius, &table.roots, observers, forced, &previous);

        let mut left: Vec<(NetId, u32)> = previous
            .iter()
            .filter(|(net, _)| !shown.contains(*net))
            .map(|(net, epoch)| (*net, *epoch))
            .collect();
        left.sort_by_key(|(net, _)| std::cmp::Reverse(depth_of(net)));
        for (root, epoch) in left {
            self.forget_sent(peer, root);
            if emit {
                self.transmit(
                    NetTarget::Peer(peer),
                    Channel::Reliable,
                    &Message::Leave { root, epoch },
                );
            }
        }

        let mut next = BTreeMap::new();
        let mut entered = Vec::new();
        for net in &shown {
            match previous.get(net) {
                Some(epoch) => {
                    next.insert(*net, *epoch);
                }
                None => {
                    let epoch = self.next_epoch;
                    self.next_epoch += 1;
                    next.insert(*net, epoch);
                    entered.push((depth_of(net), *net, epoch));
                }
            }
        }
        entered.sort_by_key(|(depth, _, _)| *depth);
        for (_, net, epoch) in entered {
            if !emit {
                continue;
            }
            if let Some(mut body) = self.spawn_body(net, world) {
                body.epoch = epoch;
                self.transmit(
                    NetTarget::Peer(peer),
                    Channel::Reliable,
                    &Message::Spawn(body),
                );
            }
        }
        self.visible.insert(peer, next);
    }

    /// Забывает последние отправленные позы поддерева `root` участнику: при возврате придёт полная.
    fn forget_sent(&mut self, peer: PeerId, root: NetId) {
        let members: HashSet<NetId> = self
            .replicas
            .iter()
            .filter(|(_, replica)| replica.root == root)
            .map(|(net, _)| *net)
            .collect();
        self.sent
            .retain(|(sent_peer, net), _| *sent_peer != peer || !members.contains(net));
    }

    /// Серверные удаления и новые объекты. Удалённые объекты сцены запоминаются для снимков.
    fn scan_removed(&mut self, world: &World) {
        let dead: Vec<NetId> = self
            .replicas
            .iter()
            .filter(|(_, replica)| !world.is_alive(replica.handle))
            .map(|(net, _)| *net)
            .collect();
        let mut scene_gone = Vec::new();
        // Объект, его корень, признак корня.
        let mut despawned = Vec::new();
        for net in dead {
            self.invalid_poses.remove(&net);
            let Some(replica) = self.replicas.remove(&net) else {
                continue;
            };
            self.by_handle.remove(&replica.handle);
            self.buffered.remove(&net);
            match replica.kind {
                Kind::Scene => {
                    if self.is_server() {
                        self.deleted_scene.insert(net);
                    }
                    scene_gone.push(net);
                }
                Kind::Child | Kind::Root(_) => {
                    self.remember_removed(net);
                    despawned.push((net, replica.root));
                }
            }
        }
        if !self.is_server() {
            return;
        }
        if !scene_gone.is_empty() {
            self.transmit(
                NetTarget::All,
                Channel::Reliable,
                &Message::SceneDeleted(scene_gone),
            );
        }
        if !self.filtering() {
            for (net, _) in despawned {
                self.transmit(NetTarget::All, Channel::Reliable, &Message::Despawn(net));
            }
            return;
        }
        // Удаление видят только участники, которым объект был виден; до очистки видимости.
        for (net, root) in &despawned {
            let viewers: Vec<PeerId> = self
                .visible
                .iter()
                .filter(|(_, roots)| roots.contains_key(root))
                .map(|(peer, _)| *peer)
                .collect();
            for viewer in viewers {
                self.transmit(
                    NetTarget::Peer(viewer),
                    Channel::Reliable,
                    &Message::Despawn(*net),
                );
            }
        }
        let dead_roots: HashSet<NetId> = despawned
            .iter()
            .filter(|(net, root)| net == root)
            .map(|(net, _)| *net)
            .collect();
        let dead_nets: HashSet<NetId> = despawned.iter().map(|(net, _)| *net).collect();
        for roots in self.visible.values_mut() {
            roots.retain(|net, _| !dead_roots.contains(net));
        }
        self.sent.retain(|(_, net), _| !dead_nets.contains(net));
    }

    /// Сервер заметил новый объект с `network_identity`: присваивает сетевой id, рассылает spawn.
    /// Id объекта на сервере генерируется `World`, клиенты получают [`replication::spawn_id`].
    fn on_spawned<S: WorldSink>(&mut self, root: &SpawnedRoot, world: &mut World, sink: &mut S) {
        if self.by_handle.contains_key(&root.handle)
            || !world.is_alive(root.handle)
            || world.network_identity(root.handle).is_none()
        {
            return;
        }
        let Some(object) = world.object(root.handle) else {
            return;
        };
        if root.prefab.len() > replication::MAX_PREFAB_BYTES {
            warn!(
                "префаб {:?} не реплицирован: путь слишком длинный",
                root.prefab
            );
            return;
        }
        let parent_replicated = object
            .parent
            .is_none_or(|parent| self.by_handle.contains_key(&parent));
        if !parent_replicated {
            warn!(
                "префаб {:?} не реплицирован: родитель не сетевой",
                root.prefab
            );
            return;
        }
        let Some(net) = NetId::spawned(self.next_serial) else {
            error!("закончились сетевые id для объектов, созданных при работе");
            return;
        };
        self.next_serial += 1;
        if !self.adopt(
            net,
            root.handle,
            Kind::Root(root.prefab.clone()),
            None,
            net,
            0,
            world,
            sink,
        ) {
            return;
        }
        self.adopt_children(net, 0, root.handle, None, true, world, sink);
        // При фильтре Spawn новому корню рассылает пересчёт значимости в конце тика: один на всю пачку.
        if !self.filtering()
            && let Some(body) = self.spawn_body(net, world)
        {
            self.transmit(NetTarget::All, Channel::Reliable, &Message::Spawn(body));
        }
    }

    fn spawn_body(&self, net: NetId, world: &World) -> Option<SpawnBody> {
        let replica = self.replicas.get(&net)?;
        let Kind::Root(prefab) = &replica.kind else {
            return None;
        };
        let object = world.object(replica.handle)?;
        let parent = match object.parent {
            Some(parent) => Some(*self.by_handle.get(&parent)?),
            None => None,
        };
        let (children, children_complete) = self.child_bodies(net, replica.handle, world);
        Some(SpawnBody {
            root: net,
            epoch: 0,
            prefab: prefab.clone(),
            id: replication::spawn_id(net, prefab),
            owner: replica.owner,
            parent,
            pose: Pose::from_local(world.local_pose(replica.handle)?),
            children,
            children_complete,
        })
    }

    /// Живые сетевые дети spawn-корня с владельцами и синхронизируемыми позами. Ребёнок считается
    /// своим, только если его id выводится из корня (как в `adopt_children`): дети вложенного
    /// корня сюда не попадают. Сверх лимита сообщения дети не передаются: признак полноты в ответе.
    fn child_bodies(
        &self,
        root_net: NetId,
        root: ObjectHandle,
        world: &World,
    ) -> (Vec<ChildBody>, bool) {
        let Some(root_id) = world.object(root).map(|object| object.id.clone()) else {
            return (Vec::new(), true);
        };
        let prefix = format!("{root_id}.");
        let mut children = Vec::new();
        for child in world.subtree(&[root]) {
            if child == root {
                continue;
            }
            let Some(relative) = world
                .object(child)
                .and_then(|object| object.id.strip_prefix(&prefix).map(str::to_owned))
            else {
                continue;
            };
            let Some(net) = self.net_of(child) else {
                continue;
            };
            if net != child_net_id(root_net, &relative) {
                continue;
            }
            let Some(replica) = self.replicas.get(&net) else {
                continue;
            };
            let Some(local) = world.local_pose(child) else {
                continue;
            };
            children.push(ChildBody {
                object: net,
                owner: replica.owner,
                mask: replica.sync.map_or(0, |sync| sync_mask(&sync)),
                pose: Pose::from_local(local),
            });
        }
        let complete = children.len() <= replication::MAX_SPAWN_CHILDREN;
        if !complete {
            warn!("у корня больше сетевых детей, чем помещается в spawn: лишние не переданы");
            children.truncate(replication::MAX_SPAWN_CHILDREN);
        }
        (children, complete)
    }

    fn send_snapshot(&mut self, peer: PeerId, world: &World, now: Instant) {
        let target = NetTarget::Peer(peer);
        let result = (|| {
            let items = self
                .snapshot_items(peer, world)
                .ok_or_else(|| NetError::InvalidMessage("неполный снимок".into()))?;
            // Сначала кодируем снимок целиком. После сбоя конец не отправляем:
            // клиент использует его как разрешение удалить невидимые корни.
            self.snapshot_generation += 1;
            let generation = self.snapshot_generation;
            let chunks = replication::snapshot_chunks(generation, &items, self.codec)?;
            let count = chunks.len() as u32;
            for chunk in chunks {
                self.try_send(target, Channel::Reliable, chunk)?;
            }
            self.try_send(
                target,
                Channel::Reliable,
                replication::encode(&Message::SnapshotEnd(generation, count), self.codec)?,
            )
        })();
        if let Err(err) = result {
            if self
                .snapshot_retry
                .insert(peer, Some(now + KEYFRAME_INTERVAL))
                .is_none()
            {
                error!("снимок для участника {peer} отложен: {err}");
            }
        } else {
            self.snapshot_retry.remove(&peer);
        }
    }

    /// Снимок для участника: при фильтре только видимые ему объекты, предки раньше потомков.
    fn snapshot_items(&self, peer: PeerId, world: &World) -> Option<Vec<SnapItem>> {
        let mut items = Vec::new();
        let mut roots: Vec<(usize, NetId)> = self
            .replicas
            .iter()
            .filter(|(net, replica)| {
                matches!(replica.kind, Kind::Root(_)) && self.view(peer, **net).is_some()
            })
            .map(|(net, replica)| (tree_depth(world, replica.handle), *net))
            .collect();
        roots.sort();
        for (_, net) in roots {
            let mut body = self.spawn_body(net, world)?;
            body.epoch = self.view(peer, net)?;
            items.push(SnapItem::Spawn(body));
        }
        for (net, replica) in &self.replicas {
            let Some(epoch) = self.view(peer, *net) else {
                continue;
            };
            let local = world.local_pose(replica.handle)?;
            let mask = replica.sync.map_or(0, |sync| sync_mask(&sync));
            items.push(SnapItem::Object {
                object: *net,
                epoch,
                owner: replica.owner,
                mask,
                pose: Pose::from_local(local),
            });
        }
        items.extend(self.deleted_scene.iter().map(|net| SnapItem::Deleted(*net)));
        Some(items)
    }

    /// Серверные состояния всем участникам: по `send_rate_hz` при изменении и keyframe раз в секунду.
    fn send_states(&mut self, world: &World, now: Instant) {
        if self.peers.is_empty() {
            return;
        }
        if self.filtering() {
            self.send_states_filtered(world, now);
            return;
        }
        let tick = self.clock.server_tick(now);
        let due = self.due_states(world, now, Stream::Everyone);
        self.send_stream(Stream::Everyone, tick, &due, now);
    }

    /// Состояния при фильтре: каждому участнику — только видимые объекты, с общим бюджетом за тик.
    /// Участники обслуживаются по кругу; участник, на котором очередь заполнилась, начнёт следующий
    /// тик первым.
    fn send_states_filtered(&mut self, world: &World, now: Instant) {
        let peers: Vec<PeerId> = self.peers.iter().copied().collect();
        let tick = self.clock.server_tick(now);
        let start = peers
            .iter()
            .position(|peer| *peer >= self.state_turn)
            .unwrap_or(0);
        let mut budget = STATE_ITEMS_PER_TICK;
        let mut blocked = None;
        for step in 0..peers.len() {
            if budget == 0 {
                break;
            }
            let peer = peers[(start + step) % peers.len()];
            let mut due = self.due_states(world, now, Stream::Viewer(peer));
            due.truncate(budget);
            budget -= due.len();
            if !due.is_empty() && self.send_stream(Stream::Viewer(peer), tick, &due, now) {
                blocked.get_or_insert(peer);
            }
        }
        self.state_turn = blocked.unwrap_or(peers[(start + 1) % peers.len()]);
    }

    /// Клиент-владелец шлёт позу своих объектов серверу.
    fn send_owned_states(&mut self, world: &World, now: Instant) {
        if !self.peers.contains(&SERVER_PEER_ID) {
            return;
        }
        let Some(local) = self.local_peer else {
            return;
        };
        let tick = self.clock.last_tick;
        let due = self.due_states(world, now, Stream::Owner(local));
        self.send_stream(Stream::Owner(local), tick, &due, now);
    }

    /// Состояния, которые пора отправить потоку. Не меняет последнюю отправленную позу: её обновляет
    /// [`Self::send_stream`] для состояний, которые приняла очередь.
    fn due_states(&mut self, world: &World, now: Instant, stream: Stream) -> Vec<StateItem> {
        let mut due = Vec::new();
        for (net, replica) in &self.replicas {
            let Some(epoch) = self.epoch_in(stream, *net, replica) else {
                continue;
            };
            let Some(sync) = replica.sync else {
                continue;
            };
            let mask = sync_mask(&sync);
            if mask == 0 {
                continue;
            }
            let Some(local) = world.local_pose(replica.handle) else {
                continue;
            };
            let pose = Pose::from_local(local);
            if !pose.valid(mask) {
                if self.invalid_poses.insert(*net) {
                    warn!(
                        "некорректная поза сетевого объекта {:#010x} пропущена",
                        net.get()
                    );
                }
                continue;
            }
            self.invalid_poses.remove(net);
            let send = match self.last_sent(stream, *net, replica) {
                None => true,
                Some((previous, at)) => {
                    let elapsed = now.saturating_duration_since(at);
                    let interval =
                        Duration::from_secs_f64(1.0 / f64::from(sync.send_rate_hz.max(1)));
                    elapsed >= KEYFRAME_INTERVAL
                        || (elapsed >= interval && pose.differs(&previous, mask, self.codec))
                }
            };
            if send {
                due.push(StateItem {
                    object: *net,
                    epoch,
                    mask,
                    pose,
                });
            }
        }
        due
    }

    /// Номер появления объекта в потоке; `None` — объекта в нём нет. У серверного потока номер —
    /// появление у участника, у остальных потоков — 0.
    fn epoch_in(&self, stream: Stream, net: NetId, replica: &Replica) -> Option<u32> {
        match stream {
            Stream::Everyone => Some(0),
            Stream::Owner(local) => owned_by(replica, Some(local)).then_some(0),
            Stream::Viewer(peer) => self.view(peer, net),
        }
    }

    /// Последняя отправленная поза объекта в потоке: у участника своя, у остальных — общая.
    fn last_sent(&self, stream: Stream, net: NetId, replica: &Replica) -> Option<(Pose, Instant)> {
        match stream {
            Stream::Viewer(peer) => self.sent.get(&(peer, net)).copied(),
            Stream::Everyone | Stream::Owner(_) => replica.last_sent,
        }
    }

    /// Отправляет состояния потоку пакетами. Последняя поза запоминается только у состояний, которые
    /// приняла очередь: непринятые уйдут в следующем тике, а не будут ждать keyframe. Возвращает
    /// `true`, если очередь команд отказала хотя бы для одного пакета.
    fn send_stream(&mut self, stream: Stream, tick: u32, due: &[StateItem], now: Instant) -> bool {
        let target = match stream {
            Stream::Everyone => NetTarget::All,
            Stream::Owner(_) => NetTarget::Server,
            Stream::Viewer(peer) => NetTarget::Peer(peer),
        };
        let mut lost = 0;
        let mut reason = None;
        for range in state_batches(due, self.codec) {
            let message = Message::States {
                tick,
                generation: self.snapshot_generation,
                items: due[range.clone()].to_vec(),
            };
            let bytes = match replication::encode(&message, self.codec) {
                Ok(bytes) => bytes,
                Err(err) => {
                    error!("пакет состояний не закодирован: {err}");
                    continue;
                }
            };
            match self.try_send(target, Channel::State, bytes) {
                Ok(()) => {
                    for item in &due[range] {
                        match stream {
                            Stream::Viewer(peer) => {
                                self.sent.insert((peer, item.object), (item.pose, now));
                            }
                            Stream::Everyone | Stream::Owner(_) => {
                                if let Some(replica) = self.replicas.get_mut(&item.object) {
                                    replica.last_sent = Some((item.pose, now));
                                }
                            }
                        }
                    }
                }
                Err(err) => {
                    lost += range.len();
                    reason = Some(err);
                }
            }
        }
        let blocked = reason.is_some();
        if let Some(err) = reason {
            warn!("{lost} состояний не отправлено: {err}");
        }
        blocked
    }

    /// Клиент применяет интерполированные позы к объектам с буфером состояний. Свои объекты
    /// (клиент — владелец) интерполяцией не трогаются: их позу ведёт локальный код.
    fn interpolate(&mut self, world: &mut World, now: Instant) {
        let Some(estimate) = self.clock.estimate(now) else {
            return;
        };
        let local = self.local_peer;
        for replica in self.replicas.values_mut() {
            let Some(sync) = replica.sync else {
                continue;
            };
            if owned_by(replica, local) {
                replica.samples.clear();
                continue;
            }
            let time = estimate - f64::from(sync.interpolation_delay_ms) / 1000.0;
            if let Some(pose) = sample_at(&mut replica.samples, time, sync.interpolate) {
                apply_pose(world, replica.handle, pose, sync_mask(&sync));
            }
        }
    }

    /// Мгновенно ставит позу и очищает буфер: снимок и буферизованные состояния.
    fn teleport(&mut self, net: NetId, pose: Pose, mask: u8, world: &mut World) {
        if let Some(replica) = self.replicas.get_mut(&net) {
            replica.samples.clear();
            apply_pose(world, replica.handle, pose, mask);
        }
    }

    /// Счётчик ошибок участника: за окно [`FAULT_WINDOW`] не больше [`FAULT_LIMIT`].
    fn fault(&mut self, peer: PeerId, count: u32, now: Instant) {
        let window = self.faults.entry(peer).or_insert(FaultWindow {
            start: now,
            count: 0,
        });
        if now.saturating_duration_since(window.start) >= FAULT_WINDOW {
            window.start = now;
            window.count = 0;
        }
        window.count = window.count.saturating_add(count);
        if window.count >= FAULT_LIMIT {
            self.faults.remove(&peer);
            warn!("участник {peer} отключён: {FAULT_REASON}");
            let _ = self.link.disconnect(peer, FAULT_REASON);
        }
    }

    /// Сетевой id объекта, если он реплицируется.
    fn net_of(&self, object: ObjectHandle) -> Option<NetId> {
        self.by_handle.get(&object).copied()
    }

    /// Объект по сетевому id, если он живой.
    fn resolve(&self, net: NetId, world: &World) -> Option<ObjectHandle> {
        self.replicas
            .get(&net)
            .map(|replica| replica.handle)
            .filter(|handle| world.is_alive(*handle))
    }

    /// Адресат RPC. `Err` — объект адресован, но неизвестен или удалён: сообщение никому не уходит.
    fn rpc_object(
        &self,
        object: Option<NetId>,
        world: &World,
    ) -> Result<Option<ObjectHandle>, NetId> {
        match object {
            None => Ok(None),
            Some(net) => self.resolve(net, world).map(Some).ok_or(net),
        }
    }

    /// Клиент: объектный RPC. Адресат создан и номер совпал — сразу в события; адресат ещё не
    /// создан (RPC обогнал Spawn) — в ограниченную очередь; устаревший номер — отбрасывается.
    #[allow(clippy::too_many_arguments)]
    fn on_object_rpc(
        &mut self,
        net: NetId,
        epoch: u32,
        name: String,
        value: ParamValue,
        size: usize,
        world: &World,
        out: &mut Vec<NetEvent>,
    ) {
        if let Some(replica) = self.replicas.get(&net) {
            if replica.epoch == epoch {
                match self.resolve(net, world) {
                    Some(handle) => out.push(NetEvent::Message {
                        peer: SERVER_PEER_ID,
                        object: Some(handle),
                        name,
                        value,
                    }),
                    None => debug!("RPC адресован удалённому объекту {:#010x}", net.get()),
                }
            } else if replica.epoch < epoch {
                self.queue_rpc(QueuedRpc {
                    net,
                    epoch,
                    name,
                    value,
                    size,
                });
            }
            return;
        }
        if epoch == 0 || self.removed.get(&net).is_some_and(|last| *last >= epoch) {
            debug!("RPC адресован неизвестному объекту {:#010x}", net.get());
            return;
        }
        self.queue_rpc(QueuedRpc {
            net,
            epoch,
            name,
            value,
            size,
        });
    }

    /// Ставит RPC в очередь ожидания создания адресата. Старые сообщения вытесняются.
    fn queue_rpc(&mut self, item: QueuedRpc) {
        self.rpc_bytes += item.size;
        self.rpc_queue.push_back(item);
        while self.rpc_queue.len() > RPC_QUEUE_MESSAGES || self.rpc_bytes > RPC_QUEUE_BYTES {
            let Some(oldest) = self.rpc_queue.pop_front() else {
                break;
            };
            self.rpc_bytes = self.rpc_bytes.saturating_sub(oldest.size);
        }
    }

    /// Отдаёт очереди RPC адресата, который только что создан с номером `epoch`.
    fn release_rpc(&mut self, net: NetId, epoch: u32, handle: ObjectHandle) {
        if self.rpc_queue.is_empty() {
            return;
        }
        let queue = std::mem::take(&mut self.rpc_queue);
        for queued in queue {
            if queued.net == net && queued.epoch == epoch {
                self.rpc_bytes = self.rpc_bytes.saturating_sub(queued.size);
                self.ready_rpc.push(NetEvent::Message {
                    peer: SERVER_PEER_ID,
                    object: Some(handle),
                    name: queued.name,
                    value: queued.value,
                });
            } else {
                self.rpc_queue.push_back(queued);
            }
        }
    }

    /// Убирает из очереди RPC, для которых `drop` вернул `true`.
    fn drop_rpc(&mut self, drop: impl Fn(&QueuedRpc) -> bool) {
        if self.rpc_queue.is_empty() {
            return;
        }
        let queue = std::mem::take(&mut self.rpc_queue);
        for queued in queue {
            if drop(&queued) {
                self.rpc_bytes = self.rpc_bytes.saturating_sub(queued.size);
            } else {
                self.rpc_queue.push_back(queued);
            }
        }
    }

    /// Снимок по запросу участника. Повтор раньше [`RESYNC_INTERVAL`] — ошибка протокола: снимок
    /// не отправляется, участник получает штраф в счётчик ошибок.
    fn on_resync(&mut self, peer: PeerId, world: &World, now: Instant) {
        if let Some(last) = self.resynced_at.get(&peer)
            && now.saturating_duration_since(*last) < RESYNC_INTERVAL
        {
            self.fault(peer, 1, now);
            return;
        }
        self.resynced_at.insert(peer, now);
        self.send_snapshot(peer, world, now);
    }

    fn transmit(&mut self, target: NetTarget, channel: Channel, message: &Message) {
        // Снимок восстановит актуальное дерево. До его постановки нельзя
        // прислать вложенный Spawn без родителя даже при рассылке всем.
        if matches!(message, Message::Spawn(_)) && !self.snapshot_retry.is_empty() {
            match target {
                NetTarget::Peer(peer) if self.snapshot_retry.contains_key(&peer) => return,
                NetTarget::All => {
                    let peers: Vec<_> = self.peers.iter().copied().collect();
                    for peer in peers {
                        self.transmit(NetTarget::Peer(peer), channel, message);
                    }
                    return;
                }
                _ => {}
            }
        }
        if let Err(err) = replication::encode(message, self.codec)
            .and_then(|bytes| self.try_send(target, channel, bytes))
        {
            error!("сообщение репликации не отправлено: {err}");
            // Одни дельты не создадут пропущенный корень даже после исправления позы.
            if matches!(message, Message::Spawn(_)) {
                for &peer in &self.peers {
                    if target == NetTarget::All || target == NetTarget::Peer(peer) {
                        self.snapshot_retry.entry(peer).or_insert(None);
                    }
                }
            }
        }
    }

    /// Отправляет сообщение; ошибка попадает в лог.
    fn send_bytes(&mut self, target: NetTarget, channel: Channel, bytes: Vec<u8>) {
        if let Err(err) = self.try_send(target, channel, bytes) {
            warn!("сообщение репликации не отправлено: {err}");
        }
    }

    /// Надёжное сообщение встаёт в очередь повтора, если очередь команд заполнена или у адресата
    /// уже ждут другие надёжные сообщения (порядок сохраняется). Ненадёжное при переполнении
    /// возвращает `QueueFull`, его потерю учитывает вызывающий.
    fn try_send(
        &mut self,
        target: NetTarget,
        channel: Channel,
        bytes: Vec<u8>,
    ) -> Result<(), NetError> {
        if channel.is_reliable() && self.has_backlog(target) {
            self.enqueue_retry(target, channel, bytes);
            return Ok(());
        }
        match self.link.send(target, channel, &bytes) {
            Err(NetError::QueueFull) if channel.is_reliable() => {
                self.enqueue_retry(target, channel, bytes);
                Ok(())
            }
            result => result,
        }
    }

    /// Ждут ли адресата надёжные сообщения в очереди повтора.
    fn has_backlog(&self, target: NetTarget) -> bool {
        match target {
            NetTarget::All => self.peers.iter().any(|peer| self.retry.contains_key(peer)),
            NetTarget::Peer(peer) => self.retry.contains_key(&peer),
            NetTarget::Server => self.retry.contains_key(&SERVER_PEER_ID),
        }
    }

    /// Ставит сообщение в очередь каждого адресата. Участник, чья очередь переполнена, отключается;
    /// очереди остальных от него не зависят. Адресат, уже не участвующий в сессии, пропускается.
    fn enqueue_retry(&mut self, target: NetTarget, channel: Channel, bytes: Vec<u8>) {
        let peers: Vec<PeerId> = match target {
            NetTarget::All => self.peers.iter().copied().collect(),
            NetTarget::Peer(peer) => vec![peer],
            NetTarget::Server => vec![SERVER_PEER_ID],
        };
        for peer in peers {
            if !self.peers.contains(&peer) {
                continue;
            }
            let queued = self.retry.get(&peer).map_or(0, |backlog| backlog.bytes);
            if queued + bytes.len() > RETRY_BYTES_LIMIT {
                self.retry.remove(&peer);
                self.snapshot_retry.remove(&peer);
                self.peers.remove(&peer);
                warn!("участник {peer} отключён: {RETRY_REASON}");
                let _ = self.link.disconnect(peer, RETRY_REASON);
                continue;
            }
            let backlog = self.retry.entry(peer).or_default();
            backlog.bytes += bytes.len();
            backlog.messages.push_back((channel, bytes.clone()));
        }
    }

    /// Отправляет очереди повтора по порядку. Очередь ждёт, пока очередь команд заполнена. При
    /// иной ошибке сети очередь участника очищается одной записью лога.
    fn flush_retry(&mut self) {
        let server = self.is_server();
        for (peer, backlog) in self.retry.iter_mut() {
            let target = if server {
                NetTarget::Peer(*peer)
            } else {
                NetTarget::Server
            };
            while let Some((channel, bytes)) = backlog.messages.pop_front() {
                match self.link.send(target, channel, &bytes) {
                    Ok(()) => backlog.bytes -= bytes.len(),
                    Err(NetError::QueueFull) => {
                        backlog.messages.push_front((channel, bytes));
                        break;
                    }
                    Err(err) => {
                        if server {
                            self.snapshot_retry.entry(*peer).or_insert(None);
                        }
                        let dropped = backlog.messages.len() + 1;
                        warn!(
                            "повторная отправка участнику {peer} остановлена: {err}; сообщений отброшено: {dropped}"
                        );
                        backlog.messages.clear();
                        backlog.bytes = 0;
                        break;
                    }
                }
            }
        }
        self.retry.retain(|_, backlog| !backlog.messages.is_empty());
    }

    #[cfg(test)]
    pub(crate) fn buffered_len(&self) -> usize {
        self.buffered.len()
    }

    #[cfg(test)]
    pub(crate) fn is_buffered(&self, net: NetId) -> bool {
        self.buffered.contains_key(&net)
    }

    #[cfg(test)]
    pub(crate) fn local_peer_known(&self) -> bool {
        self.local_peer.is_some()
    }

    #[cfg(test)]
    pub(crate) fn backlog_len(&self) -> usize {
        self.retry
            .values()
            .map(|backlog| backlog.messages.len())
            .sum()
    }
}

#[cfg(test)]
impl<L: NetLink> NetworkBridge<L> {
    /// Номер появления объекта у участника, как его видит сервер.
    pub(crate) fn visible_epoch(&self, peer: PeerId, net: NetId) -> Option<u32> {
        self.view(peer, net)
    }

    /// Номер появления, который сервер назначит следующему появлению корня.
    pub(crate) fn next_epoch(&self) -> u32 {
        self.next_epoch
    }

    pub(crate) fn queued_rpc_len(&self) -> usize {
        self.rpc_queue.len()
    }
}

/// Глубина объекта в дереве мира: число предков. Предки всегда меньше потомков.
fn tree_depth(world: &World, handle: ObjectHandle) -> usize {
    let mut depth = 0;
    let mut cursor = world.object(handle).and_then(|object| object.parent);
    while let Some(parent) = cursor {
        depth += 1;
        cursor = world.object(parent).and_then(|object| object.parent);
    }
    depth
}

/// Объект принадлежит локальному участнику: клиент-владелец ведёт его позу сам.
fn owned_by(replica: &Replica, local: Option<PeerId>) -> bool {
    local.is_some() && replica.authority == NetAuthority::Owner && replica.owner == local
}

/// Применяет поля позы, отмеченные в маске, к локальной трансформации объекта.
pub(crate) fn apply_pose(world: &mut World, handle: ObjectHandle, pose: Pose, mask: u8) {
    let Some(current) = world.local_pose(handle) else {
        return;
    };
    let mut next = current.transform();
    if mask & MASK_ROTATION != 0 {
        next.rotation_deg = pose.rotation_yxz_degrees();
    }
    if mask & MASK_SCALE != 0 {
        next.scale = pose.scale;
    }
    let mut next = current.with_transform(next);
    if mask & MASK_POSITION != 0 {
        next = next.with_position(pose.position);
    }
    if next != current {
        let _ = world.set_local_pose(handle, next);
    }
}
