//! Тесты моста репликации. Сервер и клиенты — отдельные миры, связанные общей очередью
//! сообщений без сокетов. Время продвигается явно, без ожиданий.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use engine_files::VirtualPath;
use engine_scene::network::{NetEvent, NetId, NetMode, NetRequest, NetTarget, PeerId};
use engine_scene::{
    LocalTransform, ObjectHandle, ParamValue, PrefabTemplate, SceneDocument, SpawnOptions, World,
};
use glam::Vec3;

use crate::bridge::{
    BridgeConfig, NetLink, NetworkBridge, RETRY_REASON, SpawnedRoot, WorldSink, apply_pose,
};
use crate::replication::{self, MASK_POSITION, Message, Pose, PoseCodec, StateItem, child_net_id};
use crate::{Channel, NetError, NetworkEvent};

const TICK_HZ: u32 = 30;
const POSITION_STEP: f32 = 0.01;

fn codec() -> PoseCodec {
    PoseCodec::new(POSITION_STEP).unwrap()
}
/// Столько ошибок подряд отключают участника в пределах окна.
const FAULT_BURST: usize = 32;
const STEP: Duration = Duration::from_millis(10);
const CRATE: &str = "prefabs/crate.rveprefab";
const OWNED: &str = "prefabs/owned.rveprefab";
/// Корень с числом детей больше лимита одного Spawn.
const BIG: &str = "prefabs/big.rveprefab";
const BIG_CHILDREN: usize = replication::MAX_SPAWN_CHILDREN + 1;

fn big_text() -> String {
    let mut text = "[[objects]]\nid = \"body\"\n[objects.network_identity]\n\
        [objects.network_transform]\n"
        .to_owned();
    for index in 0..BIG_CHILDREN {
        text.push_str(&format!(
            "[[objects]]\nid = \"c{index}\"\nparent = \"body\"\n\
             [objects.network_identity]\n[objects.network_transform]\n"
        ));
    }
    text
}
const HEAVY: &str = "prefabs/heavy.rveprefab";
const ALWAYS: &str = "prefabs/always.rveprefab";
const ALWAYS_TEXT: &str = "[[objects]]\nid = \"beacon\"\n[objects.network_identity]\n\
    always_relevant = true\n[objects.network_transform]\n";

const SCENE: &str = "[[objects]]\nid = \"camera\"\n[objects.camera]\n\
    [[objects]]\nid = \"box\"\n[objects.network_identity]\n[objects.network_transform]\n\
    [[objects]]\nid = \"wall\"\n";
const CRATE_TEXT: &str = "[[objects]]\nid = \"body\"\n[objects.network_identity]\n\
    [objects.network_transform]\n\
    [[objects]]\nid = \"lid\"\nparent = \"body\"\n[objects.network_identity]\n\
    [objects.network_transform]\n";
const OWNED_TEXT: &str = "[[objects]]\nid = \"body\"\n[objects.network_identity]\n\
    authority = \"owner\"\n[objects.network_transform]\n";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
enum Side {
    Server,
    Client(PeerId),
}

/// Общая очередь: сообщения переходят от одного участника к другому при `pump`.
#[derive(Default)]
struct Hub {
    inbox: HashMap<Side, VecDeque<NetworkEvent>>,
    outbox: Vec<(Side, NetTarget, Channel, Vec<u8>)>,
    clients: Vec<PeerId>,
    disconnects: Vec<(Side, PeerId, String)>,
    /// Пока `true`, состояния (канал `State`) не доходят до получателей.
    drop_state: bool,
    snapshot_messages: usize,
    /// Доставленные `SnapshotEnd`: по одному на каждый отправленный снимок.
    snapshot_ends: usize,
    /// Доставленные `Spawn`: корень и сетевые id его детей, как их передал сервер.
    spawns: Vec<(NetId, Vec<NetId>)>,
    /// Доставленные `Despawn`: адресат отправки и сетевой id.
    despawns: Vec<(NetTarget, NetId)>,
    /// Однократный отказ при отправке этой части снимка.
    fail_snapshot_index: Option<u32>,
    stall_resync: bool,
    /// Сколько состояний сервер принимает за шаг; `None` — без ограничения.
    state_budget: Option<usize>,
    state_sent: usize,
    /// Участники, чья очередь команд заполнена: надёжные сообщения к ним отклоняются `QueueFull`.
    stalled: HashSet<PeerId>,
    /// Сеть остановлена: любая отправка возвращает `Stopped`.
    stopped: bool,
}

impl Hub {
    fn deliver(&mut self, to: Side, event: NetworkEvent) {
        self.inbox.entry(to).or_default().push_back(event);
    }

    /// Закрытый участник для сервера: сообщения к нему не принимаются, пока он в `stalled`.
    fn stalled_for(&self, target: NetTarget) -> bool {
        match target {
            NetTarget::All => self
                .clients
                .iter()
                .any(|client| self.stalled.contains(client)),
            NetTarget::Peer(peer) => self.stalled.contains(&peer),
            NetTarget::Server => false,
        }
    }

    fn pump(&mut self) {
        self.state_sent = 0;
        for (from, target, channel, bytes) in std::mem::take(&mut self.outbox) {
            if channel == Channel::State && self.drop_state {
                continue;
            }
            match replication::decode(&bytes, codec()) {
                Ok(Message::Snapshot(..)) => self.snapshot_messages += 1,
                Ok(Message::SnapshotEnd(..)) => self.snapshot_ends += 1,
                Ok(Message::Despawn(net)) => self.despawns.push((target, net)),
                Ok(Message::Spawn(body)) => self.spawns.push((
                    body.root,
                    body.children.iter().map(|child| child.object).collect(),
                )),
                _ => {}
            }
            match from {
                Side::Server => {
                    let recipients: Vec<PeerId> = match target {
                        NetTarget::All => self.clients.clone(),
                        NetTarget::Peer(peer) => vec![peer],
                        NetTarget::Server => Vec::new(),
                    };
                    for peer in recipients {
                        self.deliver(
                            Side::Client(peer),
                            NetworkEvent::Message {
                                peer: 0,
                                channel,
                                bytes: bytes.clone(),
                            },
                        );
                    }
                }
                Side::Client(peer) => self.deliver(
                    Side::Server,
                    NetworkEvent::Message {
                        peer,
                        channel,
                        bytes,
                    },
                ),
            }
        }
    }
}

#[derive(Clone)]
struct Endpoint {
    side: Side,
    hub: Rc<RefCell<Hub>>,
}

impl NetLink for Endpoint {
    fn send(&self, target: NetTarget, channel: Channel, bytes: &[u8]) -> Result<(), NetError> {
        let mut hub = self.hub.borrow_mut();
        if hub.stopped {
            return Err(NetError::Stopped);
        }
        if hub.stall_resync && target == NetTarget::Server && channel == Channel::Reliable {
            return Err(NetError::QueueFull);
        }
        if self.side == Side::Server {
            if channel == Channel::State {
                if hub
                    .state_budget
                    .is_some_and(|budget| hub.state_sent >= budget)
                {
                    return Err(NetError::QueueFull);
                }
                hub.state_sent += 1;
            }
            if channel.is_reliable() && hub.stalled_for(target) {
                return Err(NetError::QueueFull);
            }
            if let Some(fail) = hub.fail_snapshot_index
                && let Ok(Message::Snapshot(_, index, _)) = replication::decode(bytes, codec())
                && index == fail
            {
                hub.fail_snapshot_index = None;
                return Err(NetError::Stopped);
            }
        }
        hub.outbox
            .push((self.side, target, channel, bytes.to_vec()));
        Ok(())
    }

    fn disconnect(&self, peer: PeerId, reason: &str) -> Result<(), NetError> {
        let mut hub = self.hub.borrow_mut();
        hub.disconnects.push((self.side, peer, reason.to_owned()));
        match self.side {
            Side::Server => {
                hub.clients.retain(|client| *client != peer);
                hub.deliver(
                    Side::Server,
                    NetworkEvent::Disconnected {
                        peer,
                        reason: reason.to_owned(),
                    },
                );
                hub.deliver(
                    Side::Client(peer),
                    NetworkEvent::Disconnected {
                        peer: 0,
                        reason: reason.to_owned(),
                    },
                );
            }
            Side::Client(me) => {
                hub.clients.retain(|client| *client != me);
                hub.deliver(
                    Side::Client(me),
                    NetworkEvent::Disconnected {
                        peer: 0,
                        reason: reason.to_owned(),
                    },
                );
                hub.deliver(
                    Side::Server,
                    NetworkEvent::Disconnected {
                        peer: me,
                        reason: reason.to_owned(),
                    },
                );
            }
        }
        Ok(())
    }

    fn poll_events(&self) -> Vec<NetworkEvent> {
        self.hub
            .borrow_mut()
            .inbox
            .entry(self.side)
            .or_default()
            .drain(..)
            .collect()
    }

    fn position_step(&self) -> Option<f32> {
        Some(POSITION_STEP)
    }
}

/// Мир сцены с заглушками скриптового хоста: тяжёлые префабы ждут загрузки, отказы задаются.
struct TestSink {
    templates: HashMap<String, PrefabTemplate>,
    heavy: HashSet<String>,
    /// Ожидающие загрузки префабы: резервы всех объектов шаблона в порядке шаблона.
    waiting: Vec<(Vec<ObjectHandle>, String, SpawnOptions)>,
    refuse: u32,
    net_state: Option<(NetMode, Option<PeerId>, Vec<PeerId>)>,
    nets: HashMap<ObjectHandle, (NetId, Option<PeerId>)>,
    events: Vec<NetEvent>,
    faults: Vec<(PeerId, u32)>,
}

impl TestSink {
    fn new(heavy: &[&str]) -> Self {
        let mut templates = HashMap::new();
        for (path, text) in [
            (CRATE, CRATE_TEXT),
            (OWNED, OWNED_TEXT),
            (HEAVY, CRATE_TEXT),
            (ALWAYS, ALWAYS_TEXT),
        ] {
            templates.insert(path.to_owned(), load_template(path, text));
        }
        templates.insert(BIG.to_owned(), load_template(BIG, &big_text()));
        Self {
            templates,
            heavy: heavy.iter().map(|path| (*path).to_owned()).collect(),
            waiting: Vec::new(),
            refuse: 0,
            net_state: None,
            nets: HashMap::new(),
            events: Vec::new(),
            faults: Vec::new(),
        }
    }

    /// Загрузка тяжёлого префаба завершилась: ждущие spawn создаются.
    fn finish_loading(&mut self, world: &mut World) {
        for (reserved, prefab, options) in std::mem::take(&mut self.waiting) {
            let template = &self.templates[&prefab];
            world
                .spawn(reserved, template, options)
                .expect("ожидающий spawn создаётся после загрузки");
            self.heavy.remove(&prefab);
        }
    }
}

fn load_template(path: &str, text: &str) -> PrefabTemplate {
    let path = VirtualPath::parse(path).unwrap();
    let mut read = |_: &VirtualPath| -> Result<String, String> { Ok(text.to_owned()) };
    PrefabTemplate::load(&path, &mut read).unwrap()
}

impl WorldSink for TestSink {
    fn set_network_state(&mut self, mode: NetMode, local_peer: Option<PeerId>, peers: Vec<PeerId>) {
        self.net_state = Some((mode, local_peer, peers));
    }

    fn set_object_net(&mut self, object: ObjectHandle, net_id: NetId, owner: Option<PeerId>) {
        self.nets.insert(object, (net_id, owner));
    }

    fn spawn(
        &mut self,
        world: &mut World,
        prefab: &str,
        options: SpawnOptions,
    ) -> Result<ObjectHandle, String> {
        if self.refuse > 0 {
            self.refuse -= 1;
            return Err("лимит объектов".to_owned());
        }
        let template = self
            .templates
            .get(prefab)
            .ok_or_else(|| format!("нет префаба {prefab}"))?;
        let root_index = template
            .objects()
            .iter()
            .position(|object| object.parent.is_none())
            .ok_or_else(|| "у префаба нет корня".to_owned())?;
        let reserved: Vec<ObjectHandle> = (0..template.objects().len())
            .map(|_| world.reserve_object())
            .collect();
        let root = reserved[root_index];
        if self.heavy.contains(prefab) {
            self.waiting.push((reserved, prefab.to_owned(), options));
            return Ok(root);
        }
        match world.spawn(reserved, template, options) {
            Ok(_) => Ok(root),
            Err(err) => Err(err.to_string()),
        }
    }

    fn despawn(&mut self, world: &mut World, root: ObjectHandle) -> bool {
        if let Some(index) = self
            .waiting
            .iter()
            .position(|(reserved, _, _)| reserved.contains(&root))
        {
            let (reserved, _, _) = self.waiting.remove(index);
            for handle in reserved {
                world.release_reservation(handle);
            }
            return true;
        }
        world.despawn_many(&[root]).is_ok()
    }

    fn queue_events(&mut self, _world: &World, events: Vec<NetEvent>) {
        self.events.extend(events);
    }

    fn drain_peer_faults(&mut self) -> Vec<(PeerId, u32)> {
        std::mem::take(&mut self.faults)
    }
}

struct Node {
    bridge: NetworkBridge<Endpoint>,
    world: World,
    sink: TestSink,
    spawned: Vec<SpawnedRoot>,
}

struct Session {
    hub: Rc<RefCell<Hub>>,
    now: Instant,
    server: Node,
    clients: Vec<Node>,
}

fn scene_world() -> World {
    let document = SceneDocument::parse("scenes/net.rvescene", SCENE).unwrap();
    World::from_document(&document).unwrap()
}

/// Зеркало объекта у участника: живой объект с тем же сетевым id.
fn mirror(node: &Node, net: NetId) -> Option<ObjectHandle> {
    node.sink
        .nets
        .iter()
        .find(|(handle, (id, _))| *id == net && node.world.is_alive(**handle))
        .map(|(handle, _)| *handle)
}

fn position_of(world: &World, handle: ObjectHandle) -> Vec3 {
    world.local_transform(handle).unwrap().position
}

fn set_position(world: &mut World, handle: ObjectHandle, position: Vec3) {
    let local = LocalTransform {
        position,
        ..LocalTransform::default()
    };
    world.set_local_transform(handle, local).unwrap();
}

fn state_message(object: NetId, x: f32) -> Message {
    Message::States {
        generation: 1,
        tick: 0,
        items: vec![StateItem {
            object,
            epoch: 0,
            mask: MASK_POSITION,
            pose: Pose {
                position: Vec3::new(x, 0.0, 0.0).into(),
                rotation: glam::Quat::IDENTITY,
                scale: Vec3::ONE,
            },
        }],
    }
}

impl Session {
    fn new() -> Self {
        Self::with_radius(0.0)
    }

    /// Сессия с сервером, у которого радиус значимости `radius` (0 — без фильтра).
    fn with_radius(radius: f32) -> Self {
        Self::with_mode(NetMode::Server, radius)
    }

    /// Сессия с хостом (сервер и локальный игрок в одном процессе) с радиусом `radius`.
    fn host_with_radius(radius: f32) -> Self {
        Self::with_mode(NetMode::Host, radius)
    }

    fn with_mode(mode: NetMode, radius: f32) -> Self {
        let hub = Rc::new(RefCell::new(Hub::default()));
        let now = Instant::now();
        let mut world = scene_world();
        let mut sink = TestSink::new(&[]);
        let bridge = NetworkBridge::attach(
            Endpoint {
                side: Side::Server,
                hub: hub.clone(),
            },
            BridgeConfig {
                mode,
                tick_hz: TICK_HZ,
                position_step: POSITION_STEP,
                interest_radius: radius,
            },
            &mut world,
            &mut sink,
            now,
        )
        .unwrap();
        Self {
            hub,
            now,
            server: Node {
                bridge,
                world,
                sink,
                spawned: Vec::new(),
            },
            clients: Vec::new(),
        }
    }

    fn connect(&mut self) -> PeerId {
        self.connect_with(&[])
    }

    /// Подключает клиента; `heavy` — префабы, которые его загрузчик держит в ожидании.
    fn connect_with(&mut self, heavy: &[&str]) -> PeerId {
        let peer = self.clients.len() as PeerId + 1;
        let mut world = scene_world();
        let mut sink = TestSink::new(heavy);
        let bridge = NetworkBridge::attach(
            Endpoint {
                side: Side::Client(peer),
                hub: self.hub.clone(),
            },
            BridgeConfig {
                mode: NetMode::Client,
                tick_hz: TICK_HZ,
                position_step: POSITION_STEP,
                interest_radius: 0.0,
            },
            &mut world,
            &mut sink,
            self.now,
        )
        .unwrap();
        {
            let mut hub = self.hub.borrow_mut();
            hub.clients.push(peer);
            hub.deliver(Side::Server, NetworkEvent::Connected { peer });
            hub.deliver(Side::Client(peer), NetworkEvent::LocalPeer { peer });
            hub.deliver(Side::Client(peer), NetworkEvent::Connected { peer: 0 });
        }
        self.clients.push(Node {
            bridge,
            world,
            sink,
            spawned: Vec::new(),
        });
        peer
    }

    fn client(&self, peer: PeerId) -> &Node {
        &self.clients[peer as usize - 1]
    }

    fn client_mut(&mut self, peer: PeerId) -> &mut Node {
        &mut self.clients[peer as usize - 1]
    }

    /// Один шаг: доставка, приём, скрипты-заглушки, тик. Сообщения из тика уйдут на следующем шаге.
    fn step(&mut self, dt: Duration) {
        self.now += dt;
        self.hub.borrow_mut().pump();
        let now = self.now;
        let server = &mut self.server;
        server
            .bridge
            .receive(&mut server.world, &mut server.sink, now);
        for client in &mut self.clients {
            client
                .bridge
                .receive(&mut client.world, &mut client.sink, now);
        }
        let server = &mut self.server;
        server
            .bridge
            .tick(&mut server.world, &mut server.sink, &server.spawned, now);
        server.spawned.clear();
        for client in &mut self.clients {
            client
                .bridge
                .tick(&mut client.world, &mut client.sink, &[], now);
        }
    }

    fn step_n(&mut self, count: usize, dt: Duration) {
        for _ in 0..count {
            self.step(dt);
        }
    }

    /// Создаёт корень префаба на сервере, как скрипт. Шаг сразу регистрирует его в мосте.
    fn spawn_on_server(&mut self, prefab: &str) -> ObjectHandle {
        let handle = self
            .server
            .sink
            .spawn(&mut self.server.world, prefab, SpawnOptions::default())
            .unwrap();
        self.server.spawned.push(SpawnedRoot {
            handle,
            prefab: prefab.to_owned(),
        });
        self.step(STEP);
        handle
    }

    /// Шлёт сообщение от участника серверу в обход своего моста: имитация чужого или испорченного пакета.
    fn inject(&mut self, from: Side, message: &Message, channel: Channel) {
        self.inject_from(from, NetTarget::Server, message, channel);
    }

    /// Шлёт сообщение в обход моста с произвольным адресатом.
    fn inject_from(&mut self, from: Side, target: NetTarget, message: &Message, channel: Channel) {
        let bytes = replication::encode(message, codec()).unwrap();
        self.hub
            .borrow_mut()
            .outbox
            .push((from, target, channel, bytes));
    }
}

fn has_rpc(events: &[NetEvent], name: &str) -> bool {
    events
        .iter()
        .any(|event| matches!(event, NetEvent::Message { name: n, .. } if n.as_str() == name))
}

/// Перехватчик предупреждений: проверяет число записей лога, а не их текст целиком.
struct Capture;

static WARNINGS: Mutex<Vec<String>> = Mutex::new(Vec::new());
static CAPTURE: Capture = Capture;

impl log::Log for Capture {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() == log::Level::Warn
    }

    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            WARNINGS.lock().unwrap().push(record.args().to_string());
        }
    }

    fn flush(&self) {}
}

fn warnings_containing(text: &str) -> usize {
    let _ = log::set_logger(&CAPTURE);
    log::set_max_level(log::LevelFilter::Warn);
    WARNINGS
        .lock()
        .unwrap()
        .iter()
        .filter(|line| line.contains(text))
        .count()
}

fn has_message(
    events: &[NetEvent],
    peer: PeerId,
    object: Option<ObjectHandle>,
    name: &str,
) -> bool {
    events.iter().any(|event| {
        matches!(
            event,
            NetEvent::Message { peer: p, object: o, name: n, .. }
                if *p == peer && *o == object && n.as_str() == name
        )
    })
}

#[test]
fn spawn_and_despawn_replicate_with_the_server_id() {
    let mut session = Session::new();
    session.connect();
    session.step_n(2, STEP);
    let root = session.spawn_on_server(CRATE);
    let net = session.server.sink.nets[&root].0;
    session.step_n(2, STEP);

    let client = session.client(1);
    let mirrored = mirror(client, net).expect("клиент создал корень с тем же сетевым id");
    assert!(
        mirror(client, child_net_id(net, "lid")).is_some(),
        "ребёнок создан"
    );
    assert!(client.sink.nets.contains_key(&mirrored));

    assert!(session.server.sink.despawn(&mut session.server.world, root));
    session.step_n(2, STEP);
    assert!(
        mirror(session.client(1), net).is_none(),
        "удаление реплицировано"
    );
}

#[test]
fn scene_deletions_reach_connected_and_late_clients() {
    let mut session = Session::new();
    session.connect();
    session.step(STEP);
    let box_handle = session.server.world.handle("box").unwrap();
    assert!(
        session
            .server
            .sink
            .despawn(&mut session.server.world, box_handle)
    );
    session.step_n(2, STEP);
    assert!(
        session.client(1).world.handle("box").is_none(),
        "удалено у подключённого"
    );

    session.connect();
    session.step_n(3, STEP);
    assert!(
        session.client(2).world.handle("box").is_none(),
        "удалено у позднего"
    );
    assert!(
        session.client(2).world.handle("wall").is_some(),
        "не сетевой объект остался"
    );
}

#[test]
fn snapshot_larger_than_one_message_recreates_every_object() {
    let mut session = Session::new();
    for _ in 0..1000 {
        session.spawn_on_server(CRATE);
    }
    session.step(STEP);
    session.connect();
    session.step_n(4, STEP);

    assert!(session.hub.borrow().snapshot_messages >= 2);
    let client = session.client(1);
    let roots = client
        .sink
        .nets
        .iter()
        .filter(|(handle, (net, _))| {
            net.is_spawned()
                && client.world.is_alive(**handle)
                && client
                    .world
                    .object(**handle)
                    .is_some_and(|object| object.parent.is_none())
        })
        .count();
    assert_eq!(roots, 1000);
}

#[test]
fn only_the_owner_moves_an_owned_object() {
    let mut session = Session::new();
    session.connect();
    session.connect();
    let root = session.spawn_on_server(OWNED);
    let net = session.server.sink.nets[&root].0;
    session.step_n(2, STEP);

    let server = &mut session.server;
    server.bridge.apply(
        vec![NetRequest::SetOwner {
            object: root,
            peer: 1,
        }],
        &mut server.world,
        &mut server.sink,
    );
    session.step_n(2, STEP);
    let owner_mirror = mirror(session.client(1), net).unwrap();
    let (net, owner) = session.client(1).sink.nets[&owner_mirror];
    assert_eq!(owner, Some(1), "владелец реплицирован");

    let node = session.client_mut(1);
    set_position(&mut node.world, owner_mirror, Vec3::new(4.0, 0.0, 0.0));
    // Владелец шлёт позу не чаще send_rate_hz (20 Гц): нужно больше 50 мс.
    session.step_n(8, STEP);
    assert!((position_of(&session.server.world, root).x - 4.0).abs() < 1e-4);

    session.inject(Side::Client(2), &state_message(net, -9.0), Channel::State);
    session.step_n(4, STEP);
    assert!(
        (position_of(&session.server.world, root).x - 4.0).abs() < 1e-4,
        "состояние не-владельца отброшено"
    );

    session.step_n(25, STEP);
    let other_mirror = mirror(session.client(2), net).unwrap();
    assert!((position_of(&session.client(2).world, other_mirror).x - 4.0).abs() < 1e-3);
}

/// `Spawn` сервера несёт живых сетевых детей корня: их id совпадают с выведенными из корня.
#[test]
fn spawn_lists_the_live_network_children_of_its_root() {
    let mut session = Session::new();
    session.connect();
    let root = session.spawn_on_server(CRATE);
    let net = session.server.sink.nets[&root].0;
    session.step_n(2, STEP);

    let spawns = session.hub.borrow().spawns.clone();
    let (_, children) = spawns
        .iter()
        .find(|(root_net, _)| *root_net == net)
        .expect("Spawn корня отправлен");
    assert_eq!(children, &vec![child_net_id(net, "lid")]);
}

#[test]
fn lost_state_messages_are_repaired_by_keyframes() {
    let mut session = Session::new();
    session.connect();
    let root = session.spawn_on_server(CRATE);
    let id = session.server.world.object(root).unwrap().id.clone();
    let net = session.server.sink.nets[&root].0;
    session.step_n(3, STEP);
    let child = session.server.world.handle(&format!("{id}.lid")).unwrap();

    session.hub.borrow_mut().drop_state = true;
    set_position(&mut session.server.world, root, Vec3::new(3.0, 0.0, 0.0));
    set_position(&mut session.server.world, child, Vec3::new(0.0, 1.0, 0.0));
    session.step_n(30, STEP);
    session.hub.borrow_mut().drop_state = false;
    session.step_n(150, STEP);

    let client = session.client(1);
    let root_mirror = mirror(client, net).unwrap();
    let child_mirror = mirror(client, child_net_id(net, "lid")).unwrap();
    assert!((position_of(&client.world, root_mirror).x - 3.0).abs() < 1e-4);
    assert!((position_of(&client.world, child_mirror).y - 1.0).abs() < 1e-4);
}

#[test]
fn heavy_prefab_buffers_the_latest_state_until_loaded() {
    let mut session = Session::new();
    session.connect_with(&[HEAVY]);
    let root = session.spawn_on_server(HEAVY);
    let net = session.server.sink.nets[&root].0;
    session.step_n(2, STEP);

    assert!(mirror(session.client(1), net).is_none(), "ещё не загружен");
    assert_eq!(session.client(1).sink.waiting.len(), 1);

    set_position(&mut session.server.world, root, Vec3::new(7.0, 0.0, 0.0));
    session.step_n(10, STEP);
    assert!(mirror(session.client(1), net).is_none());

    let node = session.client_mut(1);
    node.sink.finish_loading(&mut node.world);
    session.step_n(2, STEP);
    let mirror = mirror(session.client(1), net).expect("загружен");
    assert!((position_of(&session.client(1).world, mirror).x - 7.0).abs() < 1e-4);
}

#[test]
fn despawn_before_loading_cancels_the_pending_spawn() {
    let mut session = Session::new();
    session.connect_with(&[HEAVY]);
    let root = session.spawn_on_server(HEAVY);
    let net = session.server.sink.nets[&root].0;
    session.step_n(2, STEP);
    assert_eq!(session.client(1).sink.waiting.len(), 1);

    assert!(session.server.sink.despawn(&mut session.server.world, root));
    session.step_n(2, STEP);
    assert!(session.client(1).sink.waiting.is_empty(), "ожидание снято");
    let node = session.client_mut(1);
    node.sink.finish_loading(&mut node.world);
    session.step_n(2, STEP);
    assert!(
        mirror(session.client(1), net).is_none(),
        "объект не появился"
    );
}

#[test]
fn recovered_local_owner_starts_from_the_snapshot_and_keeps_the_server_pose() {
    let mut s = Session::new();
    s.connect();
    s.step_n(2, STEP);
    s.client_mut(1).sink.refuse = 1;
    let root = s.spawn_on_server(OWNED);
    let net = s.net_of(root);
    s.own(root, 1);
    s.place(root, 10.);
    s.step_n(4, STEP);

    let c = s.client(1);
    let handle = mirror(c, net).unwrap();
    assert_eq!(c.sink.nets[&handle].1, Some(1));
    assert_eq!(
        (
            position_of(&c.world, handle).x,
            position_of(&s.server.world, root).x
        ),
        (10., 10.)
    );
}

#[test]
fn refused_spawn_resyncs_once_and_disconnects_on_a_second_refusal() {
    let mut session = Session::new();
    session.connect();
    session.step_n(2, STEP);

    session.client_mut(1).sink.refuse = 1;
    let first = session.spawn_on_server(CRATE);
    let first_net = session.server.sink.nets[&first].0;
    session.step_n(4, STEP);
    assert!(
        mirror(session.client(1), first_net).is_some(),
        "после ресинхронизации объект создан"
    );
    assert!(session.hub.borrow().disconnects.is_empty());

    // Снимок по запросу участнику не чаще раза в RESYNC_INTERVAL: ждём окно, как между реальными отказами.
    session.step(Duration::from_secs(5));
    session.client_mut(1).sink.refuse = 2;
    session.spawn_on_server(CRATE);
    session.step_n(8, STEP);
    assert!(
        session
            .hub
            .borrow()
            .disconnects
            .iter()
            .any(|(who, peer, _)| *who == Side::Client(1) && *peer == 0),
        "повторный отказ разрывает соединение"
    );
}

#[test]
fn faulty_peers_are_disconnected_at_the_threshold_per_window() {
    let mut session = Session::new();
    session.connect();
    session.step(STEP);

    session.server.sink.faults.push((1, 31));
    session.step(STEP);
    assert!(session.hub.borrow().disconnects.is_empty(), "ниже порога");
    session.server.sink.faults.push((1, 1));
    session.step(STEP);
    assert!(
        session
            .hub
            .borrow()
            .disconnects
            .iter()
            .any(|(who, peer, _)| *who == Side::Server && *peer == 1),
        "порог достигнут"
    );

    session.connect();
    session.step(STEP);
    session.server.sink.faults.push((2, 31));
    session.step(STEP);
    session.step(Duration::from_secs(11));
    session.server.sink.faults.push((2, 31));
    session.step(STEP);
    assert!(
        !session
            .hub
            .borrow()
            .disconnects
            .iter()
            .any(|(_, peer, _)| *peer == 2),
        "окно сбросилось"
    );

    session.connect();
    session.step(STEP);
    for _ in 0..FAULT_BURST {
        let body = Message::Despawn(NetId::spawned(1).unwrap());
        session.inject(Side::Client(3), &body, Channel::Reliable);
    }
    session.step(STEP);
    assert!(
        session
            .hub
            .borrow()
            .disconnects
            .iter()
            .any(|(who, peer, _)| *who == Side::Server && *peer == 3),
        "служебные сообщения от клиента считаются ошибками"
    );
}

#[test]
fn rpc_reaches_the_other_side_as_an_event() {
    let mut session = Session::new();
    session.connect();
    session.step_n(2, STEP);

    let node = session.client_mut(1);
    node.bridge.apply(
        vec![NetRequest::Send {
            target: NetTarget::Server,
            name: "ping".to_owned(),
            value: ParamValue::Bool(true),
            reliable: true,
        }],
        &mut node.world,
        &mut node.sink,
    );
    session.step_n(2, STEP);
    assert!(
        has_message(&session.server.sink.events, 1, None, "ping"),
        "клиент → сервер"
    );

    let server = &mut session.server;
    server.bridge.apply(
        vec![NetRequest::Send {
            target: NetTarget::All,
            name: "hello".to_owned(),
            value: ParamValue::Int(3),
            reliable: false,
        }],
        &mut server.world,
        &mut server.sink,
    );
    session.step_n(2, STEP);
    assert!(
        has_message(&session.client(1).sink.events, 0, None, "hello"),
        "сервер → клиенты"
    );
    assert!(
        has_message(&session.server.sink.events, 0, None, "hello"),
        "локальный адресат"
    );

    let box_server = session.server.world.handle("box").unwrap();
    let box_client = session.client(1).world.handle("box").unwrap();
    let server = &mut session.server;
    server.bridge.apply(
        vec![NetRequest::ObjectSend {
            object: box_server,
            name: "tick".to_owned(),
            value: ParamValue::Bool(true),
            target: NetTarget::Peer(1),
            reliable: true,
        }],
        &mut server.world,
        &mut server.sink,
    );
    session.step_n(2, STEP);
    assert!(
        has_message(&session.client(1).sink.events, 0, Some(box_client), "tick"),
        "сообщение объекту доставлено экземпляру"
    );
}

#[test]
fn interpolation_lags_behind_small_moves_and_snaps_on_large_ones() {
    let mut session = Session::new();
    session.connect();
    let root = session.spawn_on_server(CRATE);
    let net = session.server.sink.nets[&root].0;
    session.step_n(3, STEP);
    let mirror = mirror(session.client(1), net).unwrap();

    set_position(&mut session.server.world, root, Vec3::new(0.5, 0.0, 0.0));
    session.step_n(20, STEP);
    assert!((position_of(&session.client(1).world, mirror).x - 0.5).abs() < 1e-3);

    set_position(&mut session.server.world, root, Vec3::new(1.0, 0.0, 0.0));
    session.step_n(2, STEP);
    let mid = position_of(&session.client(1).world, mirror).x;
    assert!(
        mid > 0.5 + 1e-3 && mid < 1.0 - 1e-3,
        "отстаёт на задержку: {mid}"
    );
    session.step_n(20, STEP);
    assert!((position_of(&session.client(1).world, mirror).x - 1.0).abs() < 1e-4);

    set_position(&mut session.server.world, root, Vec3::new(50.0, 0.0, 0.0));
    session.step_n(2, STEP);
    assert!(
        (position_of(&session.client(1).world, mirror).x - 50.0).abs() < 1e-4,
        "большой сдвиг — телепорт"
    );
}

#[test]
fn server_disconnect_switches_the_client_offline() {
    let mut session = Session::new();
    session.connect();
    session.step(STEP);
    let server = Endpoint {
        side: Side::Server,
        hub: session.hub.clone(),
    };
    server.disconnect(1, "тест").unwrap();
    session.step(STEP);

    let client = session.client(1);
    assert_eq!(
        client.sink.net_state.as_ref().map(|state| state.0),
        Some(NetMode::Offline)
    );
    assert!(client.sink.events.iter().any(|event| matches!(
        event,
        NetEvent::PeerDisconnected { peer: 0, reason } if reason == "тест"
    )));
}

#[test]
fn rpc_addressed_to_a_dead_or_unknown_object_reaches_nobody() {
    let mut session = Session::new();
    session.connect();
    let root = session.spawn_on_server(CRATE);
    let net = session.server.sink.nets[&root].0;
    session.step_n(2, STEP);
    assert!(session.server.sink.despawn(&mut session.server.world, root));
    session.step_n(2, STEP);

    let unknown = NetId::spawned(900).unwrap();
    for object in [net, unknown] {
        let message = Message::Rpc {
            epoch: 0,
            object: Some(object),
            name: "ghost".to_owned(),
            value: ParamValue::Bool(true),
        };
        session.inject(Side::Client(1), &message, Channel::Rpc);
        session.inject_from(Side::Server, NetTarget::All, &message, Channel::Rpc);
    }
    session.step_n(3, STEP);
    assert!(
        !has_rpc(&session.server.sink.events, "ghost"),
        "серверу не доставлено"
    );
    assert!(
        !has_rpc(&session.client(1).sink.events, "ghost"),
        "клиенту не доставлено"
    );
}

#[test]
fn resync_requests_are_served_once_per_interval_per_peer() {
    let mut session = Session::new();
    session.connect();
    session.step_n(2, STEP);
    let served = session.hub.borrow().snapshot_ends;

    session.inject(Side::Client(1), &Message::ResyncRequest, Channel::Reliable);
    session.step_n(2, STEP);
    assert_eq!(
        session.hub.borrow().snapshot_ends,
        served + 1,
        "первый запрос обслужен"
    );

    session.inject(Side::Client(1), &Message::ResyncRequest, Channel::Reliable);
    session.step_n(2, STEP);
    assert_eq!(
        session.hub.borrow().snapshot_ends,
        served + 1,
        "повтор раньше интервала не обслужен"
    );
    assert!(
        session.hub.borrow().disconnects.is_empty(),
        "одна лишняя просьба не отключает"
    );

    session.step(Duration::from_secs(5));
    session.inject(Side::Client(1), &Message::ResyncRequest, Channel::Reliable);
    session.step_n(2, STEP);
    assert_eq!(
        session.hub.borrow().snapshot_ends,
        served + 2,
        "после интервала снова обслужен"
    );

    for _ in 0..FAULT_BURST {
        session.inject(Side::Client(1), &Message::ResyncRequest, Channel::Reliable);
    }
    session.step(STEP);
    assert!(
        session
            .hub
            .borrow()
            .disconnects
            .iter()
            .any(|(who, peer, _)| *who == Side::Server && *peer == 1),
        "поток просьб о снимке отключает участника"
    );
}

#[test]
fn stalled_peer_is_disconnected_on_overflow_without_holding_back_others() {
    let mut session = Session::new();
    session.connect();
    session.connect();
    session.step_n(2, STEP);
    session.hub.borrow_mut().stalled.insert(2);

    // Каждое сообщение около 60 KB: при лимите 4 MiB очередь второго участника переполняется.
    let payload = "x".repeat(60_000);
    for _ in 0..80 {
        let server = &mut session.server;
        server.bridge.apply(
            vec![NetRequest::Send {
                target: NetTarget::All,
                name: "bulk".to_owned(),
                value: ParamValue::String(payload.clone()),
                reliable: true,
            }],
            &mut server.world,
            &mut server.sink,
        );
        session.step(STEP);
    }
    session.step_n(3, STEP);

    let hub = session.hub.borrow();
    assert!(
        hub.disconnects.iter().any(|(who, peer, reason)| {
            *who == Side::Server && *peer == 2 && reason == RETRY_REASON
        }),
        "переполненный участник отключён с причиной"
    );
    assert!(
        !hub.disconnects.iter().any(|(_, peer, _)| *peer == 1),
        "остальные не отключены"
    );
    drop(hub);
    let received = session
        .client(1)
        .sink
        .events
        .iter()
        .filter(|event| matches!(event, NetEvent::Message { name, .. } if name == "bulk"))
        .count();
    assert_eq!(received, 80, "участник 1 получил все сообщения");
}

#[test]
fn moving_objects_beyond_one_queue_limit_all_reach_the_replicas() {
    let mut session = Session::new();
    session.connect();
    let roots: Vec<ObjectHandle> = (0..300).map(|_| session.spawn_on_server(CRATE)).collect();
    session.step_n(3, STEP);

    // Очередь команд принимает 256 сообщений за шаг, как настоящая.
    session.hub.borrow_mut().state_budget = Some(256);
    for (index, root) in roots.iter().enumerate() {
        let x = 0.5 + index as f32 * 0.02;
        set_position(&mut session.server.world, *root, Vec3::new(x, 0.0, 0.0));
    }
    session.step_n(40, STEP);

    let client = session.client(1);
    for (index, root) in roots.iter().enumerate() {
        let net = session.server.sink.nets[root].0;
        let mirror = mirror(client, net).expect("объект реплицирован");
        let expected = 0.5 + index as f32 * 0.02;
        assert!(
            (position_of(&client.world, mirror).x - expected).abs() <= POSITION_STEP / 2.0 + 1e-4,
            "объект {index} не получил позу"
        );
    }
}

#[test]
fn late_state_of_a_despawned_object_is_not_buffered() {
    let mut session = Session::new();
    session.connect();
    let root = session.spawn_on_server(CRATE);
    let net = session.server.sink.nets[&root].0;
    session.step_n(2, STEP);
    assert!(session.server.sink.despawn(&mut session.server.world, root));
    session.step_n(2, STEP);
    assert!(mirror(session.client(1), net).is_none());

    session.inject_from(
        Side::Server,
        NetTarget::Peer(1),
        &state_message(net, 4.0),
        Channel::State,
    );
    session.step_n(2, STEP);
    assert_eq!(
        session.client(1).bridge.buffered_len(),
        0,
        "удалённый id не буферизуется"
    );
}

#[test]
fn buffer_overflow_drops_the_state_that_was_buffered_first() {
    let mut session = Session::new();
    session.connect();
    session.step(STEP);
    let first = NetId::spawned(60_000).unwrap();
    session.inject_from(
        Side::Server,
        NetTarget::Peer(1),
        &state_message(first, 1.0),
        Channel::State,
    );
    for serial in 1..=4096 {
        let object = NetId::spawned(serial).unwrap();
        session.inject_from(
            Side::Server,
            NetTarget::Peer(1),
            &state_message(object, 1.0),
            Channel::State,
        );
    }
    session.step_n(2, STEP);

    let client = session.client(1);
    assert!(
        !client.bridge.is_buffered(first),
        "самое раннее состояние вытеснено"
    );
    assert!(
        client.bridge.is_buffered(NetId::spawned(1).unwrap()),
        "младший id не вытеснен"
    );
    assert_eq!(client.bridge.buffered_len(), 4096);
}

#[test]
fn stopped_link_drops_the_backlog_with_one_warning() {
    let mut session = Session::new();
    session.connect();
    session.step_n(2, STEP);
    session.hub.borrow_mut().stalled.insert(1);
    let before = warnings_containing("повторная отправка");

    for _ in 0..5 {
        let server = &mut session.server;
        server.bridge.apply(
            vec![NetRequest::Send {
                target: NetTarget::All,
                name: "queued".to_owned(),
                value: ParamValue::Bool(true),
                reliable: true,
            }],
            &mut server.world,
            &mut server.sink,
        );
    }
    assert_eq!(session.server.bridge.backlog_len(), 5);

    session.hub.borrow_mut().stalled.clear();
    session.hub.borrow_mut().stopped = true;
    session.step(STEP);
    assert_eq!(session.server.bridge.backlog_len(), 0, "очередь очищена");
    assert_eq!(
        warnings_containing("повторная отправка") - before,
        1,
        "одна запись лога"
    );
}

#[test]
fn client_local_peer_is_unknown_until_the_server_assigns_it() {
    let mut session = Session::new();
    let peer = session.connect();
    let state = session.client(peer).sink.net_state.clone().unwrap();
    assert_eq!(state.1, None, "до LocalPeer номер неизвестен");
    assert!(!session.client(peer).bridge.local_peer_known());

    session.step(STEP);
    let state = session.client(peer).sink.net_state.clone().unwrap();
    assert_eq!(state.1, Some(peer));
}

// ---- Значимость: фильтр по радиусу вокруг объектов участника ----

/// Радиус значимости во всех тестах этого раздела.
const RADIUS: f32 = 10.0;

impl Session {
    /// Ставит корень сервера на ось X на расстояние `x`.
    fn place(&mut self, root: ObjectHandle, x: f32) {
        set_position(&mut self.server.world, root, Vec3::new(x, 0.0, 0.0));
    }

    /// Делает участника `peer` владельцем объекта сервера.
    fn own(&mut self, root: ObjectHandle, peer: PeerId) {
        let server = &mut self.server;
        server.bridge.apply(
            vec![NetRequest::SetOwner { object: root, peer }],
            &mut server.world,
            &mut server.sink,
        );
    }

    fn net_of(&self, root: ObjectHandle) -> NetId {
        self.server.sink.nets[&root].0
    }

    /// Номер появления корня, который сервер назначил участнику.
    fn epoch_for(&self, peer: PeerId, net: NetId) -> Option<u32> {
        self.server.bridge.visible_epoch(peer, net)
    }

    /// Создаёт корень префаба на сервере в точке `x` на оси X и регистрирует его в мосте.
    fn spawn_at(&mut self, prefab: &str, x: f32) -> ObjectHandle {
        let options = SpawnOptions {
            position: Some(Vec3::new(x, 0.0, 0.0).into()),
            ..SpawnOptions::default()
        };
        let handle = self
            .server
            .sink
            .spawn(&mut self.server.world, prefab, options)
            .unwrap();
        self.server.spawned.push(SpawnedRoot {
            handle,
            prefab: prefab.to_owned(),
        });
        self.step(STEP);
        handle
    }
}

fn state_message_at(object: NetId, epoch: u32, x: f32) -> Message {
    Message::States {
        generation: 1,
        tick: 0,
        items: vec![StateItem {
            object,
            epoch,
            mask: MASK_POSITION,
            pose: Pose {
                position: Vec3::new(x, 0.0, 0.0).into(),
                rotation: glam::Quat::IDENTITY,
                scale: Vec3::ONE,
            },
        }],
    }
}

#[test]
fn root_joins_the_zone_at_the_radius_and_leaves_beyond_the_hysteresis() {
    let mut session = Session::with_radius(RADIUS);
    session.connect();
    let player = session.spawn_on_server(OWNED);
    session.own(player, 1);
    let root = session.spawn_on_server(CRATE);
    let net = session.net_of(root);

    session.place(root, 20.0);
    session.step_n(2, STEP);
    assert!(
        mirror(session.client(1), net).is_none(),
        "вне радиуса корня нет"
    );

    session.place(root, 9.0);
    session.step_n(2, STEP);
    assert!(
        mirror(session.client(1), net).is_some(),
        "в радиусе приходит Spawn"
    );

    session.place(root, 10.5);
    session.step_n(2, STEP);
    assert!(
        mirror(session.client(1), net).is_some(),
        "между порогами ничего не меняется"
    );

    session.place(root, 11.5);
    session.step_n(2, STEP);
    assert!(
        mirror(session.client(1), net).is_none(),
        "дальше 1.1R приходит Leave"
    );
}

#[test]
fn owner_keeps_seeing_its_own_object_beyond_the_radius() {
    let mut session = Session::with_radius(RADIUS);
    session.connect();
    session.connect();
    let root = session.spawn_on_server(CRATE);
    let net = session.net_of(root);
    session.place(root, 500.0);
    session.own(root, 1);
    session.step_n(2, STEP);
    assert!(
        mirror(session.client(1), net).is_some(),
        "владелец видит свой объект"
    );
    assert!(
        mirror(session.client(2), net).is_none(),
        "чужой участник — нет"
    );
}

#[test]
fn always_relevant_roots_reach_everyone_and_idle_participants_see_only_that() {
    let mut session = Session::with_radius(RADIUS);
    session.connect();
    session.connect();
    let player = session.spawn_on_server(OWNED);
    session.own(player, 1);
    let beacon = session.spawn_on_server(ALWAYS);
    session.place(beacon, 1000.0);
    let far = session.spawn_on_server(CRATE);
    session.place(far, 1000.0);
    session.step_n(2, STEP);
    let beacon_net = session.net_of(beacon);
    let far_net = session.net_of(far);
    for peer in [1, 2] {
        assert!(
            mirror(session.client(peer), beacon_net).is_some(),
            "always_relevant виден"
        );
        assert!(
            mirror(session.client(peer), far_net).is_none(),
            "далёкий корень не виден"
        );
    }
}

#[test]
fn scene_objects_are_not_filtered_by_the_radius() {
    let mut session = Session::with_radius(RADIUS);
    session.connect();
    let player = session.spawn_on_server(OWNED);
    session.own(player, 1);
    let box_server = session.server.world.handle("box").unwrap();
    set_position(
        &mut session.server.world,
        box_server,
        Vec3::new(1000.0, 0.0, 0.0),
    );
    session.step_n(100, STEP);
    let box_client = session.client(1).world.handle("box").unwrap();
    assert!(
        (position_of(&session.client(1).world, box_client).x - 1000.0).abs() < 0.5,
        "объект сцены приходит, даже далеко от наблюдателя"
    );
}

#[test]
fn each_participant_sees_the_roots_near_its_own_objects() {
    let mut session = Session::with_radius(RADIUS);
    session.connect();
    session.connect();
    let first = session.spawn_on_server(OWNED);
    session.own(first, 1);
    // Владелец сам шлёт свою позу: объект сразу создаётся в нужной точке, иначе поза сбросится.
    let second = session.spawn_at(OWNED, 100.0);
    session.own(second, 2);
    let near_first = session.spawn_on_server(CRATE);
    session.place(near_first, 5.0);
    let near_second = session.spawn_on_server(CRATE);
    session.place(near_second, 95.0);
    session.step_n(2, STEP);
    let a = session.net_of(near_first);
    let b = session.net_of(near_second);
    assert!(
        mirror(session.client(1), a).is_some(),
        "первый видит свой корень"
    );
    assert!(
        mirror(session.client(1), b).is_none(),
        "первый не видит чужой корень"
    );
    assert!(
        mirror(session.client(2), b).is_some(),
        "второй видит корень у своего объекта"
    );
    assert!(
        mirror(session.client(2), a).is_none(),
        "второй не видит чужой корень"
    );
}

#[test]
fn owner_change_and_object_rpc_in_one_frame_reach_the_new_owner() {
    let mut session = Session::with_radius(RADIUS);
    session.connect();
    session.connect();
    let player = session.spawn_on_server(OWNED);
    session.own(player, 2);
    let root = session.spawn_on_server(CRATE);
    session.place(root, 500.0);
    session.step_n(2, STEP);
    let net = session.net_of(root);
    assert!(mirror(session.client(1), net).is_none());

    let server = &mut session.server;
    server.bridge.apply(
        vec![
            NetRequest::SetOwner {
                object: root,
                peer: 1,
            },
            NetRequest::ObjectSend {
                object: root,
                name: "hit".to_owned(),
                value: ParamValue::Bool(true),
                target: NetTarget::Peer(1),
                reliable: true,
            },
        ],
        &mut server.world,
        &mut server.sink,
    );
    session.step_n(2, STEP);
    let handle = mirror(session.client(1), net).expect("новый владелец получил Spawn");
    assert!(has_message(
        &session.client(1).sink.events,
        0,
        Some(handle),
        "hit"
    ));
}

#[test]
fn leave_and_respawn_in_one_receive_recreate_the_object() {
    let mut session = Session::with_radius(RADIUS);
    session.connect();
    let player = session.spawn_on_server(OWNED);
    session.own(player, 1);
    let root = session.spawn_on_server(CRATE);
    let net = session.net_of(root);
    session.step_n(2, STEP);
    let before = session.epoch_for(1, net).unwrap();

    let now = session.now;
    let server = &mut session.server;
    set_position(&mut server.world, root, Vec3::new(500.0, 0.0, 0.0));
    server
        .bridge
        .tick(&mut server.world, &mut server.sink, &[], now);
    set_position(&mut server.world, root, Vec3::ZERO);
    server
        .bridge
        .tick(&mut server.world, &mut server.sink, &[], now);
    session.step(STEP);

    assert!(
        session.epoch_for(1, net).unwrap() > before,
        "новое появление — новый номер"
    );
    assert!(
        mirror(session.client(1), net).is_some(),
        "объект пересоздан"
    );
}

#[test]
fn stale_states_of_a_past_appearance_are_ignored() {
    let mut session = Session::with_radius(RADIUS);
    session.connect();
    let player = session.spawn_on_server(OWNED);
    session.own(player, 1);
    let root = session.spawn_on_server(CRATE);
    let net = session.net_of(root);
    session.step_n(2, STEP);
    let old = session.epoch_for(1, net).unwrap();

    session.place(root, 500.0);
    session.step_n(2, STEP);
    session.place(root, 0.0);
    session.step_n(2, STEP);
    assert_ne!(session.epoch_for(1, net), Some(old));
    let handle = mirror(session.client(1), net).expect("объект снова виден");

    session.inject_from(
        Side::Server,
        NetTarget::Peer(1),
        &state_message_at(net, old, 7.0),
        Channel::State,
    );
    session.inject_from(
        Side::Server,
        NetTarget::Peer(1),
        &Message::Rpc {
            object: Some(net),
            epoch: old,
            name: "stale".to_owned(),
            value: ParamValue::Bool(true),
        },
        Channel::Rpc,
    );
    session.step_n(5, STEP);
    assert!(
        position_of(&session.client(1).world, handle).x.abs() < 0.5,
        "старое состояние отброшено"
    );
    assert!(!has_message(
        &session.client(1).sink.events,
        0,
        Some(handle),
        "stale"
    ));
}

#[test]
fn rpc_ahead_of_spawn_waits_in_the_queue_and_is_delivered() {
    let mut session = Session::with_radius(RADIUS);
    session.connect();
    let player = session.spawn_on_server(OWNED);
    session.own(player, 1);
    let root = session.spawn_on_server(CRATE);
    let net = session.net_of(root);
    session.place(root, 500.0);
    session.step_n(2, STEP);

    let upcoming = session.server.bridge.next_epoch();
    session.inject_from(
        Side::Server,
        NetTarget::Peer(1),
        &Message::Rpc {
            object: Some(net),
            epoch: upcoming,
            name: "early".to_owned(),
            value: ParamValue::Bool(true),
        },
        Channel::Rpc,
    );
    session.step_n(2, STEP);
    assert_eq!(session.client(1).bridge.queued_rpc_len(), 1);

    session.place(root, 0.0);
    session.step_n(3, STEP);
    assert_eq!(session.epoch_for(1, net), Some(upcoming));
    let handle = mirror(session.client(1), net).expect("объект появился");
    assert!(has_message(
        &session.client(1).sink.events,
        0,
        Some(handle),
        "early"
    ));
    assert_eq!(session.client(1).bridge.queued_rpc_len(), 0);
}

#[test]
fn rpc_queue_is_bounded_and_drops_the_oldest_messages() {
    let mut session = Session::with_radius(RADIUS);
    session.connect();
    let player = session.spawn_on_server(OWNED);
    session.own(player, 1);
    let root = session.spawn_on_server(CRATE);
    let net = session.net_of(root);
    session.place(root, 500.0);
    session.step_n(2, STEP);

    let upcoming = session.server.bridge.next_epoch();
    for _ in 0..300 {
        session.inject_from(
            Side::Server,
            NetTarget::Peer(1),
            &Message::Rpc {
                object: Some(net),
                epoch: upcoming,
                name: "flood".to_owned(),
                value: ParamValue::Bool(true),
            },
            Channel::Rpc,
        );
    }
    session.step_n(2, STEP);
    assert_eq!(session.client(1).bridge.queued_rpc_len(), 256);
}

#[test]
fn late_joiner_gets_a_filtered_snapshot() {
    let mut session = Session::with_radius(RADIUS);
    session.connect();
    let player = session.spawn_on_server(OWNED);
    session.own(player, 1);
    let root = session.spawn_on_server(CRATE);
    let net = session.net_of(root);
    session.step_n(2, STEP);
    assert!(mirror(session.client(1), net).is_some());

    session.connect();
    session.step_n(2, STEP);
    assert!(
        mirror(session.client(2), net).is_none(),
        "без своих объектов корень не виден"
    );

    let second = session.spawn_on_server(OWNED);
    session.own(second, 2);
    session.step_n(2, STEP);
    assert!(
        mirror(session.client(2), net).is_some(),
        "свой объект открывает зону"
    );
}

#[test]
fn nested_root_follows_its_parent_out_of_and_into_the_zone() {
    let mut session = Session::with_radius(RADIUS);
    session.connect();
    let player = session.spawn_on_server(OWNED);
    session.own(player, 1);
    let root = session.spawn_on_server(CRATE);
    let root_net = session.net_of(root);
    session.place(root, 500.0);
    session.step_n(2, STEP);

    let root_id = session.server.world.object(root).unwrap().id.clone();
    let lid = session
        .server
        .world
        .handle(&format!("{root_id}.lid"))
        .unwrap();
    let options = SpawnOptions {
        parent: Some(lid),
        ..SpawnOptions::default()
    };
    let nested = session
        .server
        .sink
        .spawn(&mut session.server.world, CRATE, options)
        .unwrap();
    session.server.spawned.push(SpawnedRoot {
        handle: nested,
        prefab: CRATE.to_owned(),
    });
    session.step_n(2, STEP);
    let nested_net = session.net_of(nested);
    assert!(
        mirror(session.client(1), nested_net).is_none(),
        "родитель вне зоны — вложенного корня нет"
    );

    session.place(root, 0.0);
    session.step_n(3, STEP);
    assert!(
        mirror(session.client(1), root_net).is_some(),
        "родитель вошёл в зону"
    );
    assert!(
        mirror(session.client(1), nested_net).is_some(),
        "вложенный корень появился вместе с ним"
    );
}

#[test]
fn leave_during_heavy_loading_cancels_the_spawn() {
    let mut session = Session::with_radius(RADIUS);
    session.connect_with(&[HEAVY]);
    let player = session.spawn_on_server(OWNED);
    session.own(player, 1);
    let root = session.spawn_on_server(HEAVY);
    let net = session.net_of(root);
    session.step_n(2, STEP);
    assert!(
        mirror(session.client(1), net).is_none(),
        "префаб ещё загружается"
    );

    session.place(root, 500.0);
    session.step_n(2, STEP);
    let node = session.client_mut(1);
    node.sink.finish_loading(&mut node.world);
    session.step_n(2, STEP);
    assert!(
        mirror(session.client(1), net).is_none(),
        "снятый до загрузки объект не появляется"
    );
}

fn rpc_names(events: &[NetEvent]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            NetEvent::Message { name, .. } => Some(name.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn object_rpc_keeps_its_arrival_order_among_other_events() {
    for radius in [0.0, RADIUS] {
        let mut session = Session::with_radius(radius);
        session.connect();
        if radius > 0.0 {
            let player = session.spawn_on_server(OWNED);
            session.own(player, 1);
        }
        let root = session.spawn_on_server(CRATE);
        let net = session.net_of(root);
        session.step_n(2, STEP);

        let epoch = session.epoch_for(1, net).expect("корень виден участнику");
        session.client_mut(1).sink.events.clear();
        session.inject_from(
            Side::Server,
            NetTarget::Peer(1),
            &Message::Rpc {
                object: Some(net),
                epoch,
                name: "object".to_owned(),
                value: ParamValue::Bool(true),
            },
            Channel::Rpc,
        );
        session.inject_from(
            Side::Server,
            NetTarget::Peer(1),
            &Message::Rpc {
                object: None,
                epoch: 0,
                name: "global".to_owned(),
                value: ParamValue::Bool(true),
            },
            Channel::Rpc,
        );
        session.step_n(2, STEP);
        assert_eq!(
            rpc_names(&session.client(1).sink.events),
            ["object", "global"],
            "радиус {radius}: порядок прихода сохраняется"
        );
    }
}

#[test]
fn leave_removes_a_deferred_nested_root_before_its_parent_loads() {
    let mut session = Session::with_radius(RADIUS);
    session.connect_with(&[HEAVY]);
    let player = session.spawn_on_server(OWNED);
    session.own(player, 1);
    let parent = session.spawn_on_server(HEAVY);
    session.step_n(2, STEP);

    // Вложенный корень появляется у клиента, пока родитель ещё загружается, и отложен.
    let parent_id = session.server.world.object(parent).unwrap().id.clone();
    let lid = session
        .server
        .world
        .handle(&format!("{parent_id}.lid"))
        .unwrap();
    let nested = session
        .server
        .sink
        .spawn(
            &mut session.server.world,
            CRATE,
            SpawnOptions {
                parent: Some(lid),
                ..SpawnOptions::default()
            },
        )
        .unwrap();
    session.server.spawned.push(SpawnedRoot {
        handle: nested,
        prefab: CRATE.to_owned(),
    });
    session.step_n(2, STEP);
    let nested_net = session.net_of(nested);

    // Вложенный корень уходит из зоны: сервер шлёт Leave, пока клиент его ещё ждёт.
    set_position(
        &mut session.server.world,
        nested,
        Vec3::new(500.0, 0.0, 0.0),
    );
    session.step_n(2, STEP);

    let node = session.client_mut(1);
    node.sink.finish_loading(&mut node.world);
    session.step_n(3, STEP);
    assert!(
        mirror(session.client(1), nested_net).is_none(),
        "снятый вложенный корень не появляется после загрузки родителя"
    );
}

#[test]
fn server_loss_cancels_the_pending_spawn_so_no_unregistered_object_appears() {
    let mut session = Session::new();
    session.connect_with(&[HEAVY]);
    let root = session.spawn_on_server(HEAVY);
    let net = session.net_of(root);
    session.step_n(2, STEP);
    assert!(
        mirror(session.client(1), net).is_none(),
        "префаб ещё загружается"
    );

    // Сервер пропал: клиент уходит в Offline, пока загрузка идёт.
    session.hub.borrow_mut().deliver(
        Side::Client(1),
        NetworkEvent::Disconnected {
            peer: 0,
            reason: "потеряна связь".to_owned(),
        },
    );
    session.step_n(2, STEP);

    let node = session.client_mut(1);
    node.sink.finish_loading(&mut node.world);
    session.step_n(2, STEP);
    let spawned = replication::spawn_id(net, HEAVY);
    assert!(
        session.client(1).world.handle(&spawned).is_none(),
        "объект, начатый до потери сервера, не появляется незарегистрированным"
    );
}

#[test]
fn truncated_child_list_keeps_the_children_it_leaves_out() {
    let mut session = Session::new();
    session.connect();
    let root = session.spawn_on_server(BIG);
    let net = session.net_of(root);
    session.step_n(3, STEP);

    let client = session.client(1);
    let mirrored = mirror(client, net).expect("корень создан");
    // Список детей в Spawn обрезан по лимиту, но ни один ребёнок сервера не удаляется клиентом.
    assert_eq!(client.world.subtree(&[mirrored]).len(), 1 + BIG_CHILDREN);
    for index in 0..BIG_CHILDREN {
        let child = child_net_id(net, &format!("c{index}"));
        assert!(
            mirror(client, child).is_some(),
            "ребёнок c{index} зарегистрирован"
        );
    }
}

#[test]
fn bridge_refuses_a_position_step_that_differs_from_the_network() {
    let hub = Rc::new(RefCell::new(Hub::default()));
    let mut world = scene_world();
    let mut sink = TestSink::new(&[]);
    let result = NetworkBridge::attach(
        Endpoint {
            side: Side::Server,
            hub,
        },
        BridgeConfig {
            mode: NetMode::Server,
            tick_hz: TICK_HZ,
            position_step: 0.5,
            interest_radius: 0.0,
        },
        &mut world,
        &mut sink,
        Instant::now(),
    );
    assert!(
        matches!(result, Err(NetError::Config(_))),
        "шаг моста должен совпадать с шагом сетевого потока"
    );
}

#[test]
fn spawn_batch_in_one_tick_reaches_every_viewer() {
    let mut session = Session::with_radius(RADIUS);
    session.connect();
    session.connect();
    let first = session.spawn_on_server(OWNED);
    session.own(first, 1);
    let second = session.spawn_on_server(OWNED);
    session.own(second, 2);
    session.step_n(2, STEP);

    // Пять корней появляются в одном тике: каждый видящий участник получает все пять.
    let mut roots = Vec::new();
    for _ in 0..5 {
        let handle = session
            .server
            .sink
            .spawn(&mut session.server.world, CRATE, SpawnOptions::default())
            .unwrap();
        session.server.spawned.push(SpawnedRoot {
            handle,
            prefab: CRATE.to_owned(),
        });
        roots.push(handle);
    }
    session.step_n(3, STEP);

    for peer in [1, 2] {
        for handle in &roots {
            let net = session.net_of(*handle);
            assert!(
                mirror(session.client(peer), net).is_some(),
                "участник {peer} получил корень {:#010x}",
                net.get()
            );
        }
    }
}

#[test]
fn despawn_outside_the_zone_reaches_only_the_viewers_of_the_root() {
    let mut session = Session::with_radius(RADIUS);
    session.connect();
    session.connect();
    let near_player = session.spawn_on_server(OWNED);
    session.own(near_player, 1);
    let far_player = session.spawn_at(OWNED, 500.0);
    session.own(far_player, 2);
    let root = session.spawn_on_server(CRATE);
    let net = session.net_of(root);
    session.step_n(2, STEP);
    assert!(
        mirror(session.client(2), net).is_none(),
        "участник 2 не видит корень"
    );

    assert!(session.server.sink.despawn(&mut session.server.world, root));
    session.step_n(3, STEP);
    let despawns = session.hub.borrow().despawns.clone();
    let recipients: Vec<NetTarget> = despawns
        .iter()
        .filter(|(_, sent)| *sent == net)
        .map(|(target, _)| *target)
        .collect();
    assert_eq!(
        recipients,
        vec![NetTarget::Peer(1)],
        "Despawn получает только видевший участник"
    );
    assert!(mirror(session.client(1), net).is_none());
}

#[test]
fn spawn_of_a_despawned_root_is_not_sent_again() {
    let mut session = Session::with_radius(RADIUS);
    session.connect();
    let player = session.spawn_on_server(OWNED);
    session.own(player, 1);
    let root = session.spawn_on_server(CRATE);
    let net = session.net_of(root);
    session.step_n(2, STEP);
    assert!(session.server.sink.despawn(&mut session.server.world, root));
    session.step_n(5, STEP);

    let spawns = session
        .hub
        .borrow()
        .spawns
        .iter()
        .filter(|(sent, _)| *sent == net)
        .count();
    assert_eq!(spawns, 1, "после удаления новый Spawn того же id не уходит");
}

#[test]
fn host_delivers_its_own_object_rpc_locally_while_remote_peers_see_only_the_zone() {
    let mut session = Session::host_with_radius(RADIUS);
    session.connect();
    let far = session.spawn_at(CRATE, 500.0);
    session.step_n(2, STEP);
    let server = &mut session.server;
    server.bridge.apply(
        vec![NetRequest::ObjectSend {
            object: far,
            name: "local".to_owned(),
            value: ParamValue::Bool(true),
            target: NetTarget::All,
            reliable: true,
        }],
        &mut server.world,
        &mut server.sink,
    );
    assert!(
        has_message(&session.server.sink.events, 0, Some(far), "local"),
        "хост получает RPC своего объекта вне зоны"
    );
    session.step_n(2, STEP);
    assert!(
        !has_rpc(&session.client(1).sink.events, "local"),
        "удалённый участник вне зоны RPC не получает"
    );
}

#[test]
fn queue_full_on_every_step_still_serves_each_participant() {
    let mut session = Session::with_radius(RADIUS);
    session.connect();
    session.connect();
    let first = session.spawn_on_server(OWNED);
    session.own(first, 1);
    let second = session.spawn_on_server(OWNED);
    session.own(second, 2);
    let crate_root = session.spawn_on_server(CRATE);
    let net = session.net_of(crate_root);
    session.step_n(3, STEP);

    // Очередь команд принимает одно состояние за шаг: участники обслуживаются по кругу.
    session.hub.borrow_mut().state_budget = Some(1);
    set_position(
        &mut session.server.world,
        crate_root,
        Vec3::new(5.0, 0.0, 0.0),
    );
    session.step_n(30, STEP);
    for peer in [1, 2] {
        let handle = mirror(session.client(peer), net).expect("корень у участника");
        assert!(
            (position_of(&session.client(peer).world, handle).x - 5.0).abs() < 1e-3,
            "участник {peer} получает движение при переполненной очереди"
        );
    }
}

#[test]
fn filtered_resync_snapshot_carries_only_visible_objects_and_returns_them_later() {
    let mut session = Session::with_radius(RADIUS);
    session.connect();
    let player = session.spawn_on_server(OWNED);
    session.own(player, 1);
    let near = session.spawn_on_server(CRATE);
    let far = session.spawn_at(CRATE, 500.0);
    session.step_n(2, STEP);
    let near_net = session.net_of(near);
    let far_net = session.net_of(far);
    assert!(mirror(session.client(1), far_net).is_none());

    session.inject(Side::Client(1), &Message::ResyncRequest, Channel::Reliable);
    session.step_n(3, STEP);
    assert!(
        mirror(session.client(1), near_net).is_some(),
        "видимый объект в снимке"
    );
    assert!(
        mirror(session.client(1), far_net).is_none(),
        "невидимый объект не в снимке"
    );

    // Объект уходит из зоны: снимок без него снимает его временно, а вернувшийся появляется снова.
    session.place(near, 500.0);
    session.step(Duration::from_secs(6));
    session.inject(Side::Client(1), &Message::ResyncRequest, Channel::Reliable);
    session.step_n(3, STEP);
    assert!(
        mirror(session.client(1), near_net).is_none(),
        "ушедший из зоны снят"
    );

    session.place(near, 0.0);
    session.step_n(3, STEP);
    assert!(
        mirror(session.client(1), near_net).is_some(),
        "вернувшийся объект появился"
    );
}

/// Маски сети меняют только свои поля; точная позиция переживает поворот, масштаб и запись
/// всех осей сетевой позы явно заменяет её.
#[test]
fn applied_pose_replaces_position_only_with_position_mask() {
    let mut world = scene_world();
    let object = world.objects()[0].handle;
    let far = engine_scene::WorldPosition::from_meters([10_000_000.01, 600.1, -0.3]).unwrap();
    world.set_exact_local_position(object, far).unwrap();
    let shown = position_of(&world, object);
    let pose = |position: Vec3| Pose {
        position: position.into(),
        scale: Vec3::splat(2.0),
        ..Pose::from_local(world.local_pose(object).unwrap())
    };
    let elsewhere = pose(Vec3::splat(7.0));
    let same = pose(shown);
    let fallen = pose(shown.with_y(-4.0));

    apply_pose(
        &mut world,
        object,
        elsewhere,
        replication::MASK_ROTATION | replication::MASK_SCALE,
    );
    assert_eq!(world.exact_local_position(object), Some(far));
    assert_eq!(
        world.local_transform(object).unwrap().scale,
        Vec3::splat(2.0)
    );
    apply_pose(&mut world, object, same, MASK_POSITION);
    assert_eq!(world.exact_local_position(object), same.position.exact());
    apply_pose(&mut world, object, fallen, MASK_POSITION);
    assert_eq!(world.exact_local_position(object), fallen.position.exact());
}

#[test]
fn centimeter_motion_survives_snapshot_owner_and_lost_state() {
    let mut session = Session::new();
    let root = session.spawn_on_server(OWNED);
    let net = session.net_of(root);
    let point = |x| engine_scene::WorldPosition::from_meters([x, -x, x]).unwrap();
    let check = |node: &Node, x: f64| {
        let handle = mirror(node, net).unwrap();
        let actual = node.world.exact_local_position(handle).unwrap().to_meters();
        for (a, b) in actual.into_iter().zip([x, -x, x]) {
            assert!((a - b).abs() < 0.00502, "{a} instead of {b}");
        }
    };
    let x = 10_000_000.01;
    session
        .server
        .world
        .set_exact_local_position(root, point(x))
        .unwrap();
    session.connect();
    session.connect();
    session.step_n(3, STEP);
    check(session.client(2), x);
    session.own(root, 1);
    session.step_n(3, STEP);
    let owner = mirror(session.client(1), net).unwrap();
    session
        .client_mut(1)
        .world
        .set_exact_local_position(owner, point(x + 0.01))
        .unwrap();
    session.step_n(30, STEP);
    check(&session.server, x + 0.01);
    check(session.client(2), x + 0.01);
    session.hub.borrow_mut().drop_state = true;
    session
        .client_mut(1)
        .world
        .set_exact_local_position(owner, point(x - 0.01))
        .unwrap();
    session.step_n(20, STEP);
    session.hub.borrow_mut().drop_state = false;
    session.step_n(150, STEP);
    check(session.client(2), x - 0.01);
}

#[test]
fn terrain_observers_follow_live_peers_children_and_owner_handoff() {
    let mut s = Session::new();
    let positions = |s: &Session| {
        s.server
            .bridge
            .terrain_observers(&s.server.world)
            .collect::<Vec<_>>()
    };
    assert!(positions(&s).is_empty());
    s.connect();
    s.connect();
    let a = s.spawn_on_server(CRATE);
    let child = s
        .server
        .world
        .handle(&format!("{}.lid", s.server.world.object(a).unwrap().id))
        .unwrap();
    let b = s.spawn_on_server(CRATE);
    s.own(child, 1);
    s.own(b, 2);
    let point = |x| engine_scene::WorldPosition::from_meters([x, 1., 0.]).unwrap();
    s.server
        .world
        .set_exact_world_position(child, point(1e7 + 0.01))
        .unwrap();
    s.server
        .world
        .set_exact_world_position(b, point(-1e7 - 0.01))
        .unwrap();
    let found = positions(&s);
    assert_eq!(found.len(), 2);
    assert!(found.contains(&(1, point(1e7 + 0.01))));
    assert!(found.contains(&(2, point(-1e7 - 0.01))));
    s.own(child, 2);
    assert!(positions(&s).iter().all(|(peer, _)| *peer == 2));
    s.hub.borrow_mut().stalled.insert(2);
    let server = &mut s.server;
    for _ in 0..80 {
        server.bridge.apply(
            vec![NetRequest::Send {
                target: NetTarget::Peer(2),
                name: "bulk".to_owned(),
                value: ParamValue::String("x".repeat(60_000)),
                reliable: true,
            }],
            &mut server.world,
            &mut server.sink,
        );
    }
    assert!(positions(&s).is_empty());
}

#[test]
fn far_interest_uses_the_owned_child_and_exact_thresholds() {
    let mut s = Session::with_radius(RADIUS);
    s.connect();
    let observer = s.spawn_on_server(CRATE);
    let child = s
        .server
        .world
        .handle(&format!(
            "{}.lid",
            s.server.world.object(observer).unwrap().id
        ))
        .unwrap();
    let root = s.spawn_on_server(CRATE);
    let net = s.net_of(root);
    let point = |x| {
        engine_scene::WorldPosition::from_meters([10_000_000.01 + x, -10_000_000.01, 10_000_000.01])
            .unwrap()
    };
    s.server
        .world
        .set_exact_local_position(observer, point(-1.))
        .unwrap();
    s.server
        .world
        .set_exact_world_position(child, point(0.))
        .unwrap();
    s.own(child, 1);
    for (distance, visible) in [
        (12., false),
        (10.01, false),
        (10., true),
        (11., true),
        (11.01, false),
    ] {
        s.server
            .world
            .set_exact_local_position(root, point(distance))
            .unwrap();
        s.step_n(3, STEP);
        assert_eq!(mirror(s.client(1), net).is_some(), visible, "{distance}");
    }
}

#[test]
fn bad_pose_cannot_block_neighbors_or_finish_a_partial_snapshot() {
    let mut s = Session::new();
    s.connect();
    let bad = s.spawn_on_server(CRATE);
    let good = s.spawn_on_server(CRATE);
    let good_net = s.net_of(good);
    let bad_net = s.net_of(bad);
    s.step_n(4, STEP);
    set_position(&mut s.server.world, bad, Vec3::splat(f32::NAN));
    set_position(&mut s.server.world, good, Vec3::splat(2.0));
    s.step_n(30, STEP);
    let client = s.client(1);
    assert!((position_of(&client.world, mirror(client, good_net).unwrap()).x - 2.).abs() < 0.001);
    s.connect();
    s.step_n(3, STEP);
    assert!(mirror(s.client(2), good_net).is_none());
    set_position(&mut s.server.world, bad, Vec3::splat(3.0));
    s.step_n(130, STEP);
    assert!(mirror(s.client(2), good_net).is_some());
    assert!(mirror(s.client(2), bad_net).is_some());

    let mut chunk = replication::encode(
        &Message::Snapshot(50, 0, vec![replication::SnapItem::Deleted(good_net)]),
        codec(),
    )
    .unwrap();
    chunk.push(255);
    s.hub
        .borrow_mut()
        .outbox
        .push((Side::Server, NetTarget::Peer(2), Channel::Reliable, chunk));
    s.inject_from(
        Side::Server,
        NetTarget::Peer(2),
        &Message::SnapshotEnd(50, 1),
        Channel::Reliable,
    );
    s.step(STEP);
    assert!(mirror(s.client(2), good_net).is_some());
    assert!(mirror(s.client(2), bad_net).is_some());
}

#[test]
fn failed_initial_spawn_reaches_existing_peers_after_pose_repair() {
    let mut s = Session::new();
    s.connect();
    s.step_n(2, STEP);
    let handle = s
        .server
        .sink
        .spawn(&mut s.server.world, CRATE, SpawnOptions::default())
        .unwrap();
    s.server.spawned.push(SpawnedRoot {
        handle,
        prefab: CRATE.to_owned(),
    });
    set_position(&mut s.server.world, handle, Vec3::splat(f32::NAN));
    s.step_n(2, STEP);
    let net = s.net_of(handle);
    assert!(mirror(s.client(1), net).is_none());
    let point =
        engine_scene::WorldPosition::from_meters([10_000_000.01, -10_000_000.01, 0.01]).unwrap();
    s.server
        .world
        .set_exact_local_position(handle, point)
        .unwrap();
    s.step_n(130, STEP);
    let client = s.client(1);
    let actual = client
        .world
        .exact_local_position(mirror(client, net).unwrap())
        .unwrap();
    assert!(
        actual
            .relative_to(point)
            .into_iter()
            .all(|d| d.abs() <= f64::from(POSITION_STEP) * 0.5 + 0.00002)
    );
}

fn nested(s: &mut Session, parent: ObjectHandle, prefab: &str) -> ObjectHandle {
    let handle = s
        .server
        .sink
        .spawn(
            &mut s.server.world,
            prefab,
            SpawnOptions {
                parent: Some(parent),
                ..Default::default()
            },
        )
        .unwrap();
    s.server.spawned.push(SpawnedRoot {
        handle,
        prefab: prefab.to_owned(),
    });
    s.step(STEP);
    handle
}
fn lid(s: &Session, root: ObjectHandle) -> ObjectHandle {
    let id = &s.server.world.object(root).unwrap().id;
    s.server.world.handle(&format!("{id}.lid")).unwrap()
}
fn far(x: f64) -> engine_scene::WorldPosition {
    engine_scene::WorldPosition::from_meters([10_000_000. + x, -10_000_000. - x, x]).unwrap()
}
#[test]
fn loading_children_keep_the_latest_pose_and_owner_before_the_next_keyframe() {
    for deferred in [false, true] {
        let mut s = Session::new();
        s.connect_with(&[HEAVY]);
        let text = CRATE_TEXT.replace(
            "[objects.network_identity]",
            "[objects.network_identity]\nauthority='owner'",
        );
        for node in [&mut s.server, &mut s.clients[0]] {
            for path in [HEAVY, CRATE] {
                node.sink
                    .templates
                    .insert(path.to_owned(), load_template(path, &text));
            }
        }
        let parent = s.spawn_on_server(HEAVY);
        let root = if deferred {
            nested(&mut s, parent, CRATE)
        } else {
            parent
        };
        let child = lid(&s, root);
        let net = s.net_of(child);
        s.step_n(2, STEP);
        s.server
            .world
            .set_exact_local_position(child, far(0.01))
            .unwrap();
        s.step_n(10, STEP);
        s.own(child, 1);
        s.own(root, 1);
        // Дельта чужой эпохи не должна вытеснить накопленную позу.
        s.inject_from(
            Side::Server,
            NetTarget::Peer(1),
            &state_message_at(net, 1, 37.),
            Channel::State,
        );
        s.step_n(2, STEP);
        let root_net = s.net_of(root);
        let client = s.client_mut(1);
        client.sink.finish_loading(&mut client.world);
        s.step_n(2, STEP);
        let client = s.client_mut(1);
        let handle = mirror(client, net).unwrap();
        assert!(
            client
                .world
                .exact_local_position(handle)
                .unwrap()
                .relative_to(far(0.01))
                .iter()
                .all(|d| d.abs() < 0.00502)
        );
        assert_eq!(client.sink.nets[&handle].1, Some(1));
        assert_eq!(
            client.sink.nets[&mirror(client, root_net).unwrap()].1,
            Some(1)
        );
        client
            .world
            .set_exact_local_position(handle, far(0.02))
            .unwrap();
        s.step_n(12, STEP);
        assert!(
            s.server
                .world
                .exact_local_position(child)
                .unwrap()
                .relative_to(far(0.02))
                .iter()
                .all(|d| d.abs() < 0.00502)
        );
    }
}

#[test]
fn delayed_snapshot_blocks_dependent_spawns_only_for_the_affected_peer() {
    for radius in [0., RADIUS] {
        let mut s = Session::with_radius(radius);
        s.connect();
        let parent = s.spawn_on_server(ALWAYS);
        let bad = s.spawn_on_server(ALWAYS);
        s.step_n(4, STEP);
        set_position(&mut s.server.world, bad, Vec3::splat(f32::NAN));
        s.connect();
        s.step_n(2, STEP);
        let a = nested(&mut s, parent, ALWAYS);
        let b = nested(&mut s, parent, ALWAYS);
        s.step_n(3, STEP);
        assert!(s.hub.borrow().disconnects.is_empty());
        for obj in [a, b] {
            assert!(mirror(s.client(1), s.net_of(obj)).is_some());
            assert!(mirror(s.client(2), s.net_of(obj)).is_none());
        }
        set_position(&mut s.server.world, bad, Vec3::ZERO);
        s.step_n(110, STEP);
        for obj in [a, b] {
            assert!(mirror(s.client(2), s.net_of(obj)).is_some());
        }
    }
}

#[test]
fn corrupt_snapshot_tag_and_lost_chunk_never_remove_live_roots() {
    for drop in [false, true] {
        let mut s = Session::new();
        s.connect();
        let root = s.spawn_on_server(CRATE);
        let net = s.net_of(root);
        s.step_n(3, STEP);
        s.inject(Side::Client(1), &Message::ResyncRequest, Channel::Reliable);
        s.step(STEP);
        let mut hub = s.hub.borrow_mut();
        let index = hub
            .outbox
            .iter()
            .position(|entry| {
                matches!(
                    replication::decode(&entry.3, codec()),
                    Ok(Message::Snapshot(..))
                )
            })
            .unwrap();
        if drop {
            hub.outbox.remove(index);
        } else {
            hub.outbox[index].3[1] = 0xff;
        }
        std::mem::drop(hub);
        s.step(STEP);
        assert!(mirror(s.client(1), net).is_some());
    }
}

#[test]
fn snapshot_attempts_never_mix_or_commit_deletions_after_a_gap() {
    let mut s = Session::new();
    s.connect();
    let root = s.spawn_on_server(CRATE);
    let net = s.net_of(root);
    s.step_n(3, STEP);
    let deleted = replication::SnapItem::Deleted(net);
    for msg in [
        Message::Snapshot(2, 0, vec![deleted.clone()]),
        Message::Snapshot(2, 0, vec![]),
        Message::Snapshot(2, 1, vec![deleted.clone()]),
        Message::SnapshotEnd(2, 2),
        // После повтора и разрыва нельзя начать то же поколение заново.
        Message::Snapshot(2, 0, vec![deleted.clone()]),
        Message::SnapshotEnd(2, 1),
        Message::Snapshot(3, 0, vec![]),
        Message::Snapshot(3, 2, vec![deleted.clone()]),
        Message::SnapshotEnd(3, 3),
        Message::Snapshot(4, 0, vec![deleted.clone()]),
        Message::Snapshot(5, 0, vec![]),
        Message::SnapshotEnd(4, 1),
        Message::SnapshotEnd(5, 2),
    ] {
        s.inject_from(Side::Server, NetTarget::Peer(1), &msg, Channel::Reliable);
    }
    s.step(STEP);
    assert!(mirror(s.client(1), net).is_some());
    // Подтверждённый пустой снимок, в отличие от одинокого конца, действительно снимает корни.
    for msg in [Message::Snapshot(6, 0, vec![]), Message::SnapshotEnd(6, 1)] {
        s.inject_from(Side::Server, NetTarget::Peer(1), &msg, Channel::Reliable);
    }
    s.step(STEP);
    assert!(mirror(s.client(1), net).is_none());
}

#[test]
fn damaged_reply_to_a_spawn_resync_retries_after_the_server_window() {
    let mut s = Session::new();
    s.connect();
    s.step_n(2, STEP);
    s.client_mut(1).sink.refuse = 1;
    let root = s.spawn_on_server(CRATE);
    let net = s.net_of(root);
    s.step_n(2, STEP);
    let mut hub = s.hub.borrow_mut();
    let part = hub
        .outbox
        .iter_mut()
        .find(|entry| {
            matches!(
                replication::decode(&entry.3, codec()),
                Ok(Message::Snapshot(..))
            )
        })
        .unwrap();
    part.3.pop();
    drop(hub);
    s.step_n(3, STEP);
    let before = s.hub.borrow().snapshot_ends;
    assert!(mirror(s.client(1), net).is_none());
    s.step(Duration::from_secs(4));
    s.step_n(3, STEP);
    assert_eq!(s.hub.borrow().snapshot_ends, before);
    s.step(Duration::from_secs(1));
    s.step_n(3, STEP);
    assert!(mirror(s.client(1), net).is_some());
    s.step(Duration::from_secs(6));
    s.step_n(3, STEP);
    assert_eq!(s.hub.borrow().snapshot_ends, before + 1);
    assert!(s.hub.borrow().disconnects.is_empty());
}

#[test]
fn snapshot_retry_after_partial_send_or_failed_backlog_restores_descendants() {
    for backlog in [false, true] {
        let mut s = Session::new();
        let parent = s.spawn_on_server(CRATE);
        let other = s.spawn_on_server(BIG);
        s.step(STEP);
        if backlog {
            s.hub.borrow_mut().stalled.insert(1);
        } else {
            s.hub.borrow_mut().fail_snapshot_index = Some(1);
        }
        s.connect();
        s.step(STEP);
        if backlog {
            assert!(s.server.bridge.backlog_len() > 0);
            s.hub.borrow_mut().stalled.clear();
            s.hub.borrow_mut().stopped = true;
            s.step(STEP);
            s.hub.borrow_mut().stopped = false;
        }
        assert_eq!(s.hub.borrow().snapshot_ends, 0);
        let child = nested(&mut s, parent, CRATE);
        let grand = nested(&mut s, child, CRATE);
        s.step(Duration::from_secs(1));
        s.step_n(3, STEP);
        assert!(s.hub.borrow().disconnects.is_empty());
        for obj in [parent, other, child, grand] {
            assert!(mirror(s.client(1), s.net_of(obj)).is_some());
        }
        assert_eq!(s.hub.borrow().snapshot_ends, 1);
    }
}

#[test]
fn parts_drift_accumulates_per_viewer_across_queue_full() {
    let mut s = Session::with_radius(RADIUS);
    s.connect();
    s.connect();
    let root = s.spawn_on_server(ALWAYS);
    let net = s.net_of(root);
    let at = |d: f64| engine_scene::WorldPosition::from_meters([100_000_000. + d, 0., 0.]).unwrap();
    s.server
        .world
        .set_exact_local_position(root, at(0.))
        .unwrap();
    s.step_n(12, STEP);
    let sent = |s: &Session| {
        s.hub
            .borrow()
            .outbox
            .iter()
            .filter_map(|(_, target, _, bytes)| {
                if let (NetTarget::Peer(peer), Ok(Message::States { items, .. })) =
                    (target, replication::decode(bytes, codec()))
                    && items.iter().any(|item| item.object == net)
                {
                    Some(*peer)
                } else {
                    None
                }
            })
            .collect::<Vec<_>>()
    };
    s.server
        .world
        .set_exact_local_position(root, at(0.003))
        .unwrap();
    s.step(STEP);
    assert!(sent(&s).is_empty());
    s.hub.borrow_mut().state_budget = Some(1);
    s.server
        .world
        .set_exact_local_position(root, at(0.006))
        .unwrap();
    s.step(STEP);
    let first = sent(&s);
    assert_eq!(first.len(), 1);
    s.step(STEP);
    assert_eq!(sent(&s), [3 - first[0]]);
    s.step_n(16, STEP);
    for peer in [1, 2] {
        let c = s.client(peer);
        assert_eq!(
            c.world.exact_local_position(mirror(c, net).unwrap()),
            Some(at(0.006))
        );
    }
}

#[test]
fn stalled_resync_is_coalesced_and_cancelled_on_disconnect() {
    let mut s = Session::new();
    s.connect();
    s.step_n(2, STEP);
    s.hub.borrow_mut().stall_resync = true;
    s.client_mut(1).sink.refuse = 1;
    let root = s.spawn_on_server(CRATE);
    let net = s.net_of(root);
    s.step_n(2, STEP);
    for _ in 0..3 {
        s.step(Duration::from_secs(6));
    }
    assert_eq!(s.client(1).bridge.backlog_len(), 0);
    s.hub.borrow_mut().stall_resync = false;
    let before = s.hub.borrow().snapshot_ends;
    s.step_n(4, STEP);
    assert_eq!(s.hub.borrow().snapshot_ends, before + 1);
    assert!(mirror(s.client(1), net).is_some());
    s.inject_from(
        Side::Server,
        NetTarget::Peer(1),
        &Message::SnapshotEnd(7, 1),
        Channel::Reliable,
    );
    s.step(STEP);
    let at_disconnect = s.hub.borrow().snapshot_ends;
    s.hub.borrow_mut().deliver(
        Side::Client(1),
        NetworkEvent::Disconnected {
            peer: 0,
            reason: "test".into(),
        },
    );
    s.step(Duration::from_secs(6));
    s.step_n(2, STEP);
    assert_eq!(s.hub.borrow().snapshot_ends, at_disconnect);
}

#[test]
fn snapshot_updates_waiting_roots_and_children_only_in_their_epoch() {
    let mut s = Session::new();
    s.connect_with(&[HEAVY]);
    let parent = s.spawn_on_server(HEAVY);
    let nested = nested(&mut s, parent, CRATE);
    s.step_n(2, STEP);
    let objects = [parent, lid(&s, parent), nested, lid(&s, nested)].map(|h| s.net_of(h));
    let mut items = Vec::new();
    for object in objects {
        for (epoch, owner, x) in [(0, 1, 0.01), (2, 2, 0.45)] {
            items.push(replication::SnapItem::Object {
                object,
                epoch,
                owner: Some(owner),
                mask: MASK_POSITION,
                pose: Pose {
                    position: far(x).into(),
                    ..Pose::default()
                },
            });
        }
    }
    for msg in [Message::Snapshot(2, 0, items), Message::SnapshotEnd(2, 1)] {
        s.inject_from(Side::Server, NetTarget::Peer(1), &msg, Channel::Reliable);
    }
    s.step(STEP);
    let c = s.client_mut(1);
    c.sink.finish_loading(&mut c.world);
    s.step(STEP);
    let c = s.client(1);
    for object in objects {
        let handle = mirror(c, object).unwrap();
        assert_eq!(c.sink.nets[&handle].1, Some(1));
        assert!(
            c.world
                .exact_local_position(handle)
                .unwrap()
                .relative_to(far(0.01))
                .iter()
                .all(|d| d.abs() <= 0.00502)
        );
    }
}

#[test]
fn unconfirmed_generation_cannot_block_the_next_snapshot() {
    for corrupt in [
        Message::SnapshotEnd(u64::MAX, 1),
        Message::Snapshot(u64::MAX, 0, vec![]),
    ] {
        let mut s = Session::new();
        s.connect();
        s.step_n(2, STEP);
        let root = s.spawn_on_server(CRATE);
        let net = s.net_of(root);
        s.step(STEP);
        for msg in [
            corrupt,
            Message::Snapshot(2, 0, vec![]),
            Message::SnapshotEnd(u64::MAX, 1),
        ] {
            s.inject_from(Side::Server, NetTarget::Peer(1), &msg, Channel::Reliable);
        }
        s.step(STEP);
        assert!(mirror(s.client(1), net).is_some());
        s.inject_from(
            Side::Server,
            NetTarget::Peer(1),
            &Message::SnapshotEnd(2, 1),
            Channel::Reliable,
        );
        s.step(STEP);
        assert!(mirror(s.client(1), net).is_none());
    }
}

#[test]
fn missing_parent_during_resync_does_not_count_as_spawn_refusal() {
    let mut s = Session::new();
    let parent = s.spawn_on_server(CRATE);
    s.step(STEP);
    s.connect();
    s.step(STEP);
    {
        let mut hub = s.hub.borrow_mut();
        hub.stall_resync = true;
        let part = hub
            .outbox
            .iter_mut()
            .find(|row| {
                matches!(
                    replication::decode(&row.3, codec()),
                    Ok(Message::Snapshot(..))
                )
            })
            .unwrap();
        part.3.pop();
    }
    let a = nested(&mut s, parent, CRATE);
    let b = nested(&mut s, parent, CRATE);
    s.step(STEP);
    assert!(s.hub.borrow().disconnects.is_empty());
    s.hub.borrow_mut().stall_resync = false;
    s.step_n(4, STEP);
    for h in [parent, a, b] {
        assert!(mirror(s.client(1), s.net_of(h)).is_some());
    }
}

#[test]
fn deferred_spawn_refusal_retries_and_counts_a_second_real_failure() {
    for failures in [1, 2] {
        let mut s = Session::new();
        let parent = s.spawn_on_server(HEAVY);
        let child = nested(&mut s, parent, CRATE);
        s.step(STEP);
        s.connect_with(&[HEAVY]);
        s.step_n(3, STEP);
        let c = s.client_mut(1);
        c.sink.finish_loading(&mut c.world);
        c.sink.refuse = failures;
        s.step_n(5, STEP);
        assert_eq!(s.hub.borrow().disconnects.len(), (failures - 1) as usize);
        assert_eq!(
            mirror(s.client(1), s.net_of(child)).is_some(),
            failures == 1
        );
    }
}

#[test]
fn snapshot_refreshes_waiting_owners_before_the_object_chunk() {
    use replication::{MASK_ROTATION, SnapItem};
    let mut s = Session::new();
    s.connect_with(&[HEAVY]);
    s.step_n(2, STEP);
    let text = CRATE_TEXT.replace(
        "[objects.network_identity]",
        "[objects.network_identity]\nauthority='owner'",
    );
    for node in [&mut s.server, &mut s.clients[0]] {
        for path in [HEAVY, CRATE] {
            node.sink
                .templates
                .insert(path.to_owned(), load_template(path, &text));
        }
    }
    let parent = s.spawn_on_server(HEAVY);
    let inner = nested(&mut s, parent, CRATE);
    s.step(STEP);
    let handles = [parent, lid(&s, parent), inner, lid(&s, inner)];
    let nets = handles.map(|h| s.net_of(h));
    for h in handles {
        s.own(h, 1);
        s.place(h, 10.);
    }
    s.inject(Side::Client(1), &Message::ResyncRequest, Channel::Reliable);
    s.step(STEP);

    // Доставляем два блока по отдельности. Между ними завершается загрузка.
    let (spawns, objects) = std::mem::take(&mut s.hub.borrow_mut().outbox)
        .into_iter()
        .find_map(|row| match replication::decode(&row.3, codec()).unwrap() {
            Message::Snapshot(2, 0, items) => Some(items),
            _ => None,
        })
        .unwrap()
        .into_iter()
        .partition(|i| matches!(i, SnapItem::Spawn(_)));
    let delta = Message::States {
        tick: 1,
        generation: 2,
        items: nets
            .map(|object| StateItem {
                object,
                epoch: 0,
                mask: MASK_ROTATION,
                pose: Pose {
                    rotation: glam::Quat::from_rotation_y(0.5),
                    ..Pose::default()
                },
            })
            .to_vec(),
    };
    s.inject_from(Side::Server, NetTarget::Peer(1), &delta, Channel::State);
    s.inject_from(
        Side::Server,
        NetTarget::Peer(1),
        &Message::Snapshot(2, 0, spawns),
        Channel::Reliable,
    );
    s.step(STEP);
    let c = s.client_mut(1);
    c.sink.finish_loading(&mut c.world);
    s.step(STEP);
    for net in nets {
        let c = s.client(1);
        let h = mirror(c, net).unwrap();
        assert_eq!(c.sink.nets[&h].1, Some(1));
        let local = c.world.local_transform(h).unwrap();
        assert_eq!(local.position.x, 10.);
        assert!((local.rotation_deg.y - 0.5f32.to_degrees()).abs() < 0.01);
    }
    // К приходу Object уже действующий владелец успел сдвинуть корень локально.
    let c = s.client_mut(1);
    let local_root = mirror(c, nets[0]).unwrap();
    set_position(&mut c.world, local_root, Vec3::new(11., 0., 0.));
    for msg in [Message::Snapshot(2, 1, objects), Message::SnapshotEnd(2, 2)] {
        s.inject_from(Side::Server, NetTarget::Peer(1), &msg, Channel::Reliable);
    }
    s.step(STEP);
    assert_eq!(position_of(&s.client(1).world, local_root).x, 11.);
    for h in handles {
        assert_eq!(position_of(&s.server.world, h).x, 10.);
    }
}

#[test]
fn delayed_snapshot_preserves_newer_child_state_on_owner_handoff() {
    for (slow, deferred, state_first) in [
        (true, false, true),
        (true, true, true),
        (false, false, true),
        (false, false, false),
    ] {
        let mut s = Session::new();
        let text = CRATE_TEXT.replace(
            "[objects.network_identity]",
            "[objects.network_identity]\nauthority='owner'",
        );
        for path in [HEAVY, CRATE] {
            s.server
                .sink
                .templates
                .insert(path.to_owned(), load_template(path, &text));
        }
        let parent = s.spawn_on_server(HEAVY);
        let root = if deferred {
            nested(&mut s, parent, CRATE)
        } else {
            parent
        };
        let child = lid(&s, root);
        let net = s.net_of(child);
        s.server
            .world
            .set_exact_local_position(child, far(0.))
            .unwrap();
        s.step(STEP);
        s.connect_with(if slow { &[HEAVY] } else { &[] });
        for path in [HEAVY, CRATE] {
            s.client_mut(1)
                .sink
                .templates
                .insert(path.to_owned(), load_template(path, &text));
        }
        s.step(STEP);
        let snapshot: Vec<_> = std::mem::take(&mut s.hub.borrow_mut().outbox)
            .into_iter()
            .filter(|row| row.2 == Channel::Reliable)
            .collect();
        s.server
            .world
            .set_exact_local_position(child, far(0.01))
            .unwrap();
        if state_first {
            s.step_n(12, STEP);
            assert!(s.client(1).bridge.is_buffered(net));
            s.hub.borrow_mut().outbox.extend(snapshot);
        } else {
            // Снимок, дельта и смена владельца пришли до первого шага интерполяции.
            s.step(Duration::from_millis(120));
            s.hub.borrow_mut().outbox.splice(..0, snapshot);
        }
        s.own(child, 1);
        s.step(STEP);
        let c = s.client_mut(1);
        c.sink.finish_loading(&mut c.world);
        s.step_n(4, STEP);
        let c = s.client(1);
        let h = mirror(c, net).unwrap();
        assert_eq!(c.sink.nets[&h].1, Some(1));
        for (node, handle) in [(c, h), (&s.server, child)] {
            assert!(
                node.world
                    .exact_local_position(handle)
                    .unwrap()
                    .relative_to(far(0.01))
                    .iter()
                    .all(|d| d.abs() <= 0.00502),
                "slow={slow}, deferred={deferred}"
            );
        }
    }
}

#[test]
fn snapshot_orders_partial_fields_independently_of_equal_and_wrapped_ticks() {
    use replication::{MASK_ROTATION, SnapItem};
    for (before, after) in [(7, 7), (u32::MAX, 0)] {
        let mut s = Session::new();
        let parent = s.spawn_on_server(HEAVY);
        let deferred = nested(&mut s, parent, CRATE);
        let ready = s.spawn_on_server(CRATE);
        s.step(STEP);
        s.connect_with(&[HEAVY]);
        s.step_n(3, STEP);
        let roots = [parent, deferred, ready];
        let objects = roots.map(|h| s.net_of(lid(&s, h)));
        let state = |generation, tick, mask, x| Message::States {
            generation,
            tick,
            items: objects
                .map(|object| StateItem {
                    object,
                    epoch: 0,
                    mask,
                    pose: Pose {
                        position: far(x).into(),
                        rotation: glam::Quat::from_rotation_y(0.5),
                        ..Pose::default()
                    },
                })
                .to_vec(),
        };
        let snapshot = |generation, x| {
            let items = roots
                .into_iter()
                .chain(roots.map(|h| lid(&s, h)))
                .map(|h| SnapItem::Object {
                    object: s.net_of(h),
                    epoch: 0,
                    owner: None,
                    mask: MASK_POSITION | MASK_ROTATION,
                    pose: Pose {
                        position: far(x).into(),
                        ..Pose::default()
                    },
                })
                .collect();
            Message::Snapshot(generation, 0, items)
        };
        let repair = snapshot(2, 0.02);
        let next = snapshot(3, 0.03);
        for (msg, channel) in [
            (state(1, before, MASK_POSITION, 0.01), Channel::State),
            (state(2, after, MASK_ROTATION, 0.), Channel::State),
            (repair, Channel::Reliable),
            (Message::SnapshotEnd(2, 1), Channel::Reliable),
        ] {
            s.inject_from(Side::Server, NetTarget::Peer(1), &msg, channel);
        }
        s.step(STEP);
        let c = s.client_mut(1);
        c.sink.finish_loading(&mut c.world);
        s.step(STEP);
        let check = |c: &Node, x, angle: f32| {
            for net in objects {
                let h = mirror(c, net).unwrap();
                let local = c.world.local_transform(h).unwrap();
                assert!((local.rotation_deg.y - angle).abs() < 0.01);
                assert!(
                    c.world
                        .exact_local_position(h)
                        .unwrap()
                        .relative_to(far(x))
                        .iter()
                        .all(|d| d.abs() <= 0.00502)
                );
            }
        };
        check(s.client(1), 0.02, 0.5f32.to_degrees());
        for msg in [next, Message::SnapshotEnd(3, 1)] {
            s.inject_from(Side::Server, NetTarget::Peer(1), &msg, Channel::Reliable);
        }
        s.inject_from(
            Side::Server,
            NetTarget::Peer(1),
            &state(2, after, MASK_POSITION, 0.04),
            Channel::State,
        );
        s.step(STEP);
        check(s.client(1), 0.03, 0.);
    }
}
