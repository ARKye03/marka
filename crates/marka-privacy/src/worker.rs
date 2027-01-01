use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;

use pipewire::client::{Client, ClientListener};
use pipewire::context::ContextRc;
use pipewire::link::{Link, LinkListener, LinkState};
use pipewire::main_loop::MainLoopRc;
use pipewire::node::{Node, NodeListener};
use pipewire::registry::{GlobalObject, Registry};
use pipewire::spa::utils::dict::DictRef;
use pipewire::types::ObjectType;
use smol::channel::Sender;

use crate::graph::{Graph, Props, may_consume_video};
use crate::{Update, User};

const RETRY: Duration = Duration::from_secs(2);

/// Keeps one object's events coming. Each listener is declared before its proxy because it must
/// be dropped first.
#[expect(dead_code, reason = "held only to keep the subscriptions alive")]
enum Bound {
    Node(NodeListener, Node),
    Client(ClientListener, Client),
    Link(LinkListener, Link),
}

struct State {
    graph: RefCell<Graph>,
    last: RefCell<Option<Vec<User>>>,
    tx: Sender<Update>,
    main_loop: MainLoopRc,
}

impl State {
    fn update(&self, change: impl FnOnce(&mut Graph)) {
        let mut graph = self.graph.borrow_mut();
        change(&mut graph);
        let users = graph.users();
        let mut last = self.last.borrow_mut();
        if last.as_ref() == Some(&users) {
            return;
        }
        log::debug!("privacy: in use: {users:?}");
        if self.tx.try_send(Update::PipeWire(users.clone())).is_err() {
            self.main_loop.quit();
        }
        *last = Some(users);
    }
}

fn to_props(dict: Option<&DictRef>) -> Props {
    dict.into_iter()
        .flat_map(DictRef::iter)
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

fn bind(
    registry: &Registry,
    object: &GlobalObject<&DictRef>,
    state: &Rc<State>,
) -> Result<Option<Bound>, pipewire::Error> {
    let id = object.id;
    let on_info = state.clone();
    Ok(match object.type_ {
        ObjectType::Node => {
            let props = to_props(object.props);
            let consumer = may_consume_video(&props);
            state.update(|g| g.node(id, props));
            if !consumer {
                return Ok(None);
            }
            let node: Node = registry.bind(object)?;
            let listener = node
                .add_listener_local()
                .info(move |info| {
                    let props = to_props(info.props());
                    if !props.is_empty() {
                        log::debug!("privacy: video consumer {id}: {props:?}");
                    }
                    on_info.update(|g| g.node(id, props));
                })
                .register();
            Some(Bound::Node(listener, node))
        }
        ObjectType::Client => {
            let client: Client = registry.bind(object)?;
            let listener = client
                .add_listener_local()
                .info(move |info| {
                    let props = to_props(info.props());
                    on_info.update(|g| g.client(id, props));
                })
                .register();
            Some(Bound::Client(listener, client))
        }
        ObjectType::Link => {
            let link: Link = registry.bind(object)?;
            let listener = link
                .add_listener_local()
                .info(move |info| {
                    let active = matches!(info.state(), LinkState::Active);
                    let (output, input) = (info.output_node_id(), info.input_node_id());
                    on_info.update(|g| g.link(id, output, input, active));
                })
                .register();
            Some(Bound::Link(listener, link))
        }
        _ => None,
    })
}

/// Follows the graph until the connection ends. Returns whether the server ever answered.
fn follow(context: &ContextRc, state: &Rc<State>) -> Result<bool, pipewire::Error> {
    let core = context.connect_rc(None)?;
    let answered = Rc::new(Cell::new(false));
    let on_info = answered.clone();
    let on_error = state.clone();
    let _core_listener = core
        .add_listener_local()
        .info(move |_| on_info.set(true))
        .error(move |id, _, res, message| {
            // Errors of other ids are about one object, such as one that left while being bound.
            if id == pipewire::core::PW_ID_CORE {
                log::debug!("privacy: PipeWire connection error {res}: {message}");
                on_error.main_loop.quit();
            }
        })
        .register();

    let registry = core.get_registry_rc()?;
    let weak = registry.downgrade();
    let bound = Rc::new(RefCell::new(HashMap::new()));
    let removed = bound.clone();
    let on_global = state.clone();
    let on_remove = state.clone();
    let _registry_listener = registry
        .add_listener_local()
        .global(move |object| {
            let Some(registry) = weak.upgrade() else {
                return;
            };
            match bind(&registry, object, &on_global) {
                Ok(Some(b)) => {
                    bound.borrow_mut().insert(object.id, b);
                }
                Ok(None) => {}
                Err(e) => log::warn!("privacy: cannot follow PipeWire object {}: {e}", object.id),
            }
        })
        .global_remove(move |id| {
            removed.borrow_mut().remove(&id);
            on_remove.update(|g| g.remove(id));
        })
        .register();

    state.main_loop.run();
    Ok(answered.get())
}

pub(crate) fn run(tx: Sender<Update>) {
    pipewire::init();
    let started = MainLoopRc::new(None).and_then(|l| Ok((ContextRc::new(&l, None)?, l)));
    let (context, main_loop) = match started {
        Ok(s) => s,
        Err(e) => {
            log::error!("privacy: cannot start the PipeWire client: {e}");
            return;
        }
    };
    let state = Rc::new(State {
        graph: RefCell::default(),
        last: RefCell::default(),
        tx,
        main_loop,
    });

    let mut outage = false;
    loop {
        let result = follow(&context, &state);
        if state.tx.is_closed() {
            return;
        }
        if matches!(result, Ok(true)) {
            outage = false;
        }
        if !outage {
            outage = true;
            match result {
                Ok(_) => log::warn!("privacy: lost PipeWire, retrying"),
                Err(e) => log::warn!("privacy: cannot connect to PipeWire, retrying: {e}"),
            }
        }
        state.update(|g| *g = Graph::default());
        std::thread::sleep(RETRY);
    }
}
