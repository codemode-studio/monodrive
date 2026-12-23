use accesskit::{
    Action, ActionHandler, ActionRequest, ActivationHandler, Affine, DeactivationHandler, Node,
    NodeId, Rect, Role, Toggled, TreeId, TreeInfo, TreeUpdate,
};
use accesskit_unix::Adapter;
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

// Blood's ui_host_abi_gen.h packs a declaration-ordered tree and one UTF-8 buffer.
#[repr(C)]
#[derive(Clone, Copy)]
struct Element {
    id: u64,
    parent: u64,
    x: f32,
    y: f32,
    width: f32,
    height: f32,
    label_at: u32,
    label_len: u32,
    value_at: u32,
    value_len: u32,
    position: u32,
    size: u32,
    role: u8,
    flags: u8,
    reserved: u16,
    padding: u32,
}

impl Element {
    fn node(&self, text: &[u8]) -> Node {
        let role = match self.role {
            1 => Role::Grid,
            2 => Role::ScrollView,
            3 => Role::List,
            4 => Role::ListItem,
            5 => Role::Heading,
            6 => Role::Label,
            7 => Role::Button,
            8 => Role::TextInput,
            9 => Role::Switch,
            10 => Role::Dialog,
            _ => Role::GenericContainer,
        };
        let mut node = Node::new(role);
        node.set_bounds(Rect::new(0., 0., self.width.into(), self.height.into()));
        node.set_transform(Affine::translate((f64::from(self.x), f64::from(self.y))));
        let read = |at: u32, len: u32| {
            text.get(at as usize..at as usize + len as usize)
                .and_then(|s| str::from_utf8(s).ok())
                .unwrap_or_default()
        };
        let label = read(self.label_at, self.label_len);
        let value = read(self.value_at, self.value_len);
        if role == Role::Label {
            node.set_value(label);
        } else if !label.is_empty() {
            node.set_label(label);
        }
        if role == Role::Switch {
            node.set_toggled(if value == "mixed" {
                Toggled::Mixed
            } else if self.flags & 1 != 0 {
                Toggled::True
            } else {
                Toggled::False
            });
        } else if !value.is_empty() || role == Role::TextInput {
            node.set_value(value);
        }
        if self.flags & 2 != 0 {
            node.set_expanded(true);
        }
        if self.flags & 16 != 0 {
            node.set_selected(self.flags & 4 != 0);
        }
        if self.flags & 32 != 0 {
            node.set_read_only();
        }
        if self.flags & 8 != 0 {
            node.set_disabled();
        } else if role == Role::TextInput {
            node.add_action(Action::Focus);
        } else if matches!(role, Role::Button | Role::Switch) || self.flags & 16 != 0 {
            node.add_action(Action::Click);
            node.add_action(Action::Focus);
        }
        if self.position > 0 {
            node.set_position_in_set((self.position - 1) as usize);
        }
        node
    }
}

#[derive(Default)]
struct Frame {
    elements: Vec<Element>,
    text: Vec<u8>,
    focus: u64,
    scale: f32,
}

impl Frame {
    fn tree(&self) -> TreeUpdate {
        let root = NodeId(0);
        let mut window = Node::new(Role::Window);
        window.set_label("Monodrive");
        window.set_transform(Affine::scale(self.scale.into()));
        let mut nodes = Vec::with_capacity(1 + self.elements.len());
        nodes.push((root, window));
        let mut index = HashMap::with_capacity(self.elements.len());
        for e in &self.elements {
            let parent = index.get(&e.parent).copied().unwrap_or(0usize);
            nodes[parent].1.push_child(NodeId(e.id));
            if e.size != 0 {
                nodes[parent].1.set_size_of_set(e.size as usize);
            }
            index.insert(e.id, nodes.len());
            nodes.push((NodeId(e.id), e.node(&self.text)));
        }
        let focus = index.get(&self.focus).map_or(root, |i| nodes[*i].0);
        TreeUpdate {
            nodes,
            tree: Some(TreeInfo::new(root)),
            tree_id: TreeId::ROOT,
            focus,
        }
    }
}

struct Initial(Arc<Mutex<Frame>>);

impl ActivationHandler for Initial {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        Some(self.0.lock().unwrap_or_else(|e| e.into_inner()).tree())
    }
}

struct Host(u64);

impl ActionHandler for Host {
    fn do_action(&mut self, request: ActionRequest) {
        let action = match request.action {
            Action::Click => 1,
            Action::Focus => 2,
            _ => return,
        };
        const EV_A11Y_ACTION: u64 = 17;
        super::post_event(self.0, EV_A11Y_ACTION, action, request.target_node.0);
    }
}

impl DeactivationHandler for Host {
    fn deactivate_accessibility(&mut self) {}
}

struct Window {
    adapter: Adapter,
    latest: Arc<Mutex<Frame>>,
}

impl Window {
    #[unsafe(no_mangle)]
    extern "C" fn monodrive_access_open(host: u64, focused: bool) -> Box<Self> {
        let latest = Arc::new(Mutex::new(Frame {
            scale: 1.,
            ..Frame::default()
        }));
        let mut adapter = Adapter::new(Initial(latest.clone()), Host(host), Host(host));
        adapter.update_window_focus_state(focused);
        Box::new(Self { adapter, latest })
    }

    #[unsafe(no_mangle)]
    extern "C" fn monodrive_access_focus(&mut self, focused: bool) {
        self.adapter.update_window_focus_state(focused);
    }

    #[unsafe(no_mangle)]
    extern "C" fn monodrive_access_close(window: Box<Self>) {
        drop(window);
    }

    #[unsafe(no_mangle)]
    unsafe extern "C" fn monodrive_access_update(
        &mut self,
        elements: *const Element,
        count: usize,
        text: *const u8,
        len: usize,
        focus: u64,
        scale: f32,
    ) {
        // Blood lends both buffers for this call only. An empty slice can have a null pointer.
        let elements = if count == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(elements, count) }
        };
        let text = if len == 0 {
            &[]
        } else {
            unsafe { std::slice::from_raw_parts(text, len) }
        };
        {
            let mut latest = self.latest.lock().unwrap_or_else(|e| e.into_inner());
            latest.elements.clear();
            latest.elements.extend_from_slice(elements);
            latest.text.clear();
            latest.text.extend_from_slice(text);
            latest.focus = focus;
            latest.scale = scale;
        }
        self.adapter
            .update_if_active(|| self.latest.lock().unwrap_or_else(|e| e.into_inner()).tree());
    }
}
