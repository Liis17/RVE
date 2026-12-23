//! Фоновая проверка существования недавних проектов.
//!
//! Недоступный сетевой диск может держать обращение к файлу десятки секунд, поэтому каждая
//! папка проверяется в своём потоке, а UI читает только последние результаты. Потоки никто не
//! ждёт: зависшая проверка не задерживает ни остальные строки списка, ни выход из редактора.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};

type Check = Arc<dyn Fn(&Path) -> bool + Send + Sync>;
type Waker = Arc<dyn Fn() + Send + Sync>;

pub struct RecentProjectChecks {
    check: Check,
    waker: Waker,
    sender: Sender<(PathBuf, bool)>,
    receiver: Receiver<(PathBuf, bool)>,
    /// Последние известные результаты.
    found: HashMap<PathBuf, bool>,
    /// Папки, проверка которых ещё идёт; вторая проверка той же папки не запускается.
    running: HashSet<PathBuf>,
    /// Список, для которого запущена последняя проверка.
    checked: Vec<PathBuf>,
    /// Последние кадры, на которых показаны стартовый экран и меню Open Recent.
    shown: [Option<u64>; 2],
}

impl Default for RecentProjectChecks {
    fn default() -> Self {
        Self::with_check(|dir| dir.join("project.rveproject").is_file())
    }
}

impl RecentProjectChecks {
    fn with_check(check: impl Fn(&Path) -> bool + Send + Sync + 'static) -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            check: Arc::new(check),
            waker: Arc::new(|| {}),
            sender,
            receiver,
            found: HashMap::new(),
            running: HashSet::new(),
            checked: Vec::new(),
            shown: [None; 2],
        }
    }

    /// `waker` вызывается из потока проверки, когда её результат готов к [`Self::poll`].
    pub fn set_waker(&mut self, waker: impl Fn() + Send + Sync + 'static) {
        self.waker = Arc::new(waker);
    }

    /// Забирает готовые результаты; `true` — список нужно перерисовать.
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        while let Ok(result) = self.receiver.try_recv() {
            self.accept(result);
            changed = true;
        }
        changed
    }

    /// Вызывается на каждом кадре `pass`, где виден список `projects`. Запускает проверку, если
    /// список изменился или не был виден на прошлом кадре. `menu` отличает меню Open Recent от
    /// стартового экрана.
    pub fn show(&mut self, pass: u64, projects: &[PathBuf], menu: bool) {
        let shown = self.shown[usize::from(menu)].replace(pass);
        let reopened = shown.is_none_or(|shown| pass > shown + 1);
        if !reopened && self.checked == projects {
            return;
        }
        self.checked = projects.to_vec();
        self.found.retain(|dir, _| projects.contains(dir));
        for dir in projects {
            if self.running.insert(dir.clone()) {
                self.start(dir.clone());
            }
        }
    }

    /// Результат последней проверки; `None`, пока первая проверка не закончилась.
    pub fn found(&self, dir: &Path) -> Option<bool> {
        self.found.get(dir).copied()
    }

    fn start(&mut self, dir: PathBuf) {
        let check = Arc::clone(&self.check);
        let waker = Arc::clone(&self.waker);
        let sender = self.sender.clone();
        let path = dir.clone();
        let spawned = std::thread::Builder::new()
            .name("rve-recent-project".to_owned())
            .spawn(move || {
                let found = check(&path);
                if sender.send((path, found)).is_ok() {
                    waker();
                }
            });
        if spawned.is_err() {
            // Без проверки строка остаётся доступной: открытие само сообщит об ошибке.
            self.accept((dir, true));
        }
    }

    fn accept(&mut self, (dir, found): (PathBuf, bool)) {
        self.running.remove(&dir);
        if self.checked.contains(&dir) {
            self.found.insert(dir, found);
        }
    }

    /// Ждёт, пока незаконченных проверок останется не больше `running`; только для тестов.
    #[cfg(test)]
    pub fn wait(&mut self, running: usize) {
        while self.running.len() > running {
            let result = self.receiver.recv().unwrap();
            self.accept(result);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[test]
    fn stuck_check_blocks_neither_other_projects_nor_the_exit() {
        let (release, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let started = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&started);
        let mut checks = RecentProjectChecks::with_check(move |dir| {
            if dir == Path::new("network") {
                counter.fetch_add(1, Ordering::SeqCst);
                let _ = gate.lock().unwrap().recv();
            }
            dir != Path::new("missing")
        });
        let projects = ["network", "local", "missing"].map(PathBuf::from);

        // Второй показ после перерыва не запускает ещё одну проверку зависшей папки.
        for pass in [1, 10] {
            checks.show(pass, &projects, false);
            checks.wait(1);
            assert_eq!(checks.found(&projects[0]), None);
            assert_eq!(checks.found(&projects[1]), Some(true));
            assert_eq!(checks.found(&projects[2]), Some(false));
        }
        release.send(()).unwrap();
        checks.wait(0);
        assert_eq!(checks.found(&projects[0]), Some(true));
        assert_eq!(started.load(Ordering::SeqCst), 1);

        // Следующая проверка снова зависает; уничтожение состояния её не ждёт.
        checks.show(20, &projects, false);
        drop(checks);
        drop(release);
    }

    #[test]
    fn finished_check_wakes_the_editor_once_its_result_can_be_polled() {
        let (release, gate) = mpsc::channel::<()>();
        let gate = Mutex::new(gate);
        let mut checks = RecentProjectChecks::with_check(move |_| {
            let _ = gate.lock().unwrap().recv();
            true
        });
        let (wake, wakes) = mpsc::channel();
        checks.set_waker(move || {
            let _ = wake.send(());
        });
        let project = PathBuf::from("project");
        checks.show(1, std::slice::from_ref(&project), false);
        assert!(!checks.poll());
        assert_eq!(checks.found(&project), None);

        release.send(()).unwrap();
        wakes.recv().unwrap();
        assert!(checks.poll());
        assert_eq!(checks.found(&project), Some(true));
        assert!(!checks.poll());
    }

    #[test]
    fn results_refresh_when_the_list_reopens_or_changes_but_not_every_frame() {
        let exists = Arc::new(AtomicBool::new(true));
        let calls = Arc::new(AtomicUsize::new(0));
        let mut checks = RecentProjectChecks::with_check({
            let (exists, calls) = (Arc::clone(&exists), Arc::clone(&calls));
            move |_| {
                calls.fetch_add(1, Ordering::SeqCst);
                exists.load(Ordering::SeqCst)
            }
        });
        let one = [PathBuf::from("a")];
        for pass in 1..=3 {
            checks.show(pass, &one, false);
            checks.wait(0);
        }
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(checks.found(&one[0]), Some(true));

        // Пока идёт повторная проверка, виден прежний результат.
        exists.store(false, Ordering::SeqCst);
        checks.show(5, &one, false);
        assert_eq!(checks.found(&one[0]), Some(true));
        checks.wait(0);
        assert_eq!(checks.found(&one[0]), Some(false));

        exists.store(true, Ordering::SeqCst);
        let two = [PathBuf::from("b"), PathBuf::from("a")];
        checks.show(6, &two, false);
        checks.wait(0);
        assert_eq!(checks.found(&two[0]), Some(true));
        assert_eq!(checks.found(&two[1]), Some(true));
        assert_eq!(calls.load(Ordering::SeqCst), 4);
    }
}
