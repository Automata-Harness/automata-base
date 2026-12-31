//! The shared scene tree, block kinds, semantic state and actions.

use std::ops::{Deref, DerefMut};

use serde::{Deserialize, Serialize};

/// Stable semantic identifier for a scene node.
pub type NodeId = String;

/// Semantic accessibility role exposed by every backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Role {
    Application,
    Banner,
    Main,
    Navigation,
    Complementary,
    Heading,
    Paragraph,
    Button,
    Textbox,
    List,
    ListItem,
    TabList,
    Tab,
    TabPanel,
    Dialog,
    Status,
    Log,
    Feed,
    Article,
    Toolbar,
    Region,
    Link,
    CheckBox,
    ComboBox,
    Option,
    Canvas,
    Figure,
    Img,
    Separator,
    Code,
}

/// The block kinds the transcript renders.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BlockKind {
    User,
    Markdown,
    Code,
    Math,
    Diagram,
    Diff,
    Table,
    Tree,
    Json,
    Log,
    Cell,
    Note,
    Progress,
    Permission,
    Plan,
    Compaction,
    Image,
    Video,
    Chart,
}

/// Modal kinds.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ModalKind {
    Palette,
    Help,
    Artifact,
    Permission,
    ModuleDetail,
    AgentDetail,
    List,
    Form,
}

/// Semantic node kinds in the shared scene tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum NodeKind {
    App,
    Header,
    Transcript,
    Block(BlockKind),
    Rail,
    Panel,
    Live,
    Prompt,
    Status,
    Modal(ModalKind),
    Toast,
    Button,
    Input,
    Text,
    List,
    ListItem,
    TabList,
    Tab,
    Container,
    Canvas,
    Image,
    Separator,
    Custom(String),
}

/// What an interactive node accepts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Action {
    Click,
    Type,
    Key,
    Focus,
    Scroll,
    Toggle,
    Expand,
    Collapse,
    Select,
    Submit,
    Close,
    Rerun,
}

impl Action {
    /// Whether this action applies to an interactive control.
    #[must_use]
    pub const fn is_pointer(&self) -> bool {
        matches!(
            self,
            Self::Click
                | Self::Toggle
                | Self::Expand
                | Self::Collapse
                | Self::Select
                | Self::Submit
                | Self::Close
                | Self::Rerun
        )
    }
}

/// Grouped presentation flags for a node state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodePresentationState {
    #[serde(default)]
    pub visible: bool,
    #[serde(default)]
    pub disabled: bool,
    #[serde(default)]
    pub selected: bool,
    #[serde(flatten)]
    expansion: NodeExpansionState,
}

/// Grouped focus and activity flags for a node state.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeExpansionState {
    #[serde(default)]
    pub expanded: bool,
    #[serde(default)]
    pub focused: bool,
    #[serde(default)]
    pub busy: bool,
}

/// Observable semantic state of one node.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeState {
    #[serde(flatten)]
    core: NodePresentationState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

impl NodeState {
    #[must_use]
    pub fn visible() -> Self {
        Self {
            core: NodePresentationState {
                visible: true,
                ..NodePresentationState::default()
            },
            value: None,
        }
    }
}

impl Deref for NodeState {
    type Target = NodePresentationState;

    fn deref(&self) -> &Self::Target {
        &self.core
    }
}

impl DerefMut for NodeState {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.core
    }
}

impl Deref for NodePresentationState {
    type Target = NodeExpansionState;

    fn deref(&self) -> &Self::Target {
        &self.expansion
    }
}

impl DerefMut for NodePresentationState {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.expansion
    }
}

/// One node in the retained scene tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Node {
    pub id: NodeId,
    pub role: Role,
    pub kind: NodeKind,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_fallback: Option<String>,
    #[serde(default)]
    pub actions: Vec<Action>,
    #[serde(default)]
    pub state: NodeState,
    #[serde(default)]
    pub children: Vec<Self>,
}

impl Node {
    #[must_use]
    pub fn new(id: impl Into<String>, role: Role, kind: NodeKind, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            role,
            kind,
            name: name.into(),
            text: None,
            text_fallback: None,
            actions: Vec::new(),
            state: NodeState::default(),
            children: Vec::new(),
        }
    }

    #[must_use]
    pub fn text(mut self, text: impl Into<String>) -> Self {
        self.text = Some(text.into());
        self
    }

    #[must_use]
    pub fn fallback(mut self, fallback: impl Into<String>) -> Self {
        self.text_fallback = Some(fallback.into());
        self
    }

    #[must_use]
    pub fn actions(mut self, actions: impl IntoIterator<Item = Action>) -> Self {
        self.actions = actions.into_iter().collect();
        self
    }

    #[must_use]
    pub fn state(mut self, state: NodeState) -> Self {
        self.state = state;
        self
    }

    #[must_use]
    pub fn child(mut self, child: Self) -> Self {
        self.children.push(child);
        self
    }

    /// A flattened semantic view used by accessible trees and automation.
    #[must_use]
    pub fn semantic_nodes(&self) -> Vec<SemanticNode> {
        let mut nodes = Vec::new();
        self.collect_semantic(&mut nodes);
        nodes
    }

    fn collect_semantic(&self, out: &mut Vec<SemanticNode>) {
        out.push(SemanticNode {
            id: self.id.clone(),
            role: self.role.clone(),
            kind: self.kind.clone(),
            name: self.name.clone(),
            text: self.text.clone(),
            actions: self.actions.clone(),
            state: self.state.clone(),
        });
        for child in &self.children {
            child.collect_semantic(out);
        }
    }

    /// Find one node by its semantic id.
    #[must_use]
    pub fn find(&self, id: &str) -> Option<&Self> {
        if self.id == id {
            return Some(self);
        }
        self.children.iter().find_map(|child| child.find(id))
    }
}

/// Flat semantic node entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SemanticNode {
    pub id: String,
    pub role: Role,
    pub kind: NodeKind,
    pub name: String,
    pub text: Option<String>,
    pub actions: Vec<Action>,
    pub state: NodeState,
}

/// A complete scene for one client view.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Scene {
    pub title: String,
    pub theme: String,
    pub root: Node,
}

impl Scene {
    #[must_use]
    pub fn new(title: impl Into<String>, theme: impl Into<String>, root: Node) -> Self {
        Self {
            title: title.into(),
            theme: theme.into(),
            root,
        }
    }

    /// All semantic nodes in depth-first order.
    #[must_use]
    pub fn semantic_nodes(&self) -> Vec<SemanticNode> {
        self.root.semantic_nodes()
    }
}

/// Plain-text fallback for a block kind with no richer rendering available.
#[must_use]
pub fn block_fallback(kind: &BlockKind, content: &str) -> String {
    match kind {
        BlockKind::Math => format!("```math\n{content}\n```"),
        BlockKind::Diagram => format!("[diagram]\n{content}"),
        BlockKind::Image => format!("[image] {content}"),
        BlockKind::Video => format!("[video] {content}"),
        BlockKind::Chart => format!("[chart]\n{content}"),
        BlockKind::Diff
        | BlockKind::Table
        | BlockKind::Tree
        | BlockKind::Json
        | BlockKind::Log
        | BlockKind::Cell
        | BlockKind::Note
        | BlockKind::Progress
        | BlockKind::Permission
        | BlockKind::Plan
        | BlockKind::Compaction
        | BlockKind::User
        | BlockKind::Markdown
        | BlockKind::Code => content.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::{Action, BlockKind, Node, NodeKind, NodeState, Role, Scene, block_fallback};

    #[test]
    fn tree_flattens_and_finds_nodes() {
        let root = Node::new("app", Role::Application, NodeKind::App, "Automata").child(
            Node::new("send", Role::Button, NodeKind::Button, "Send")
                .actions([Action::Click, Action::Submit])
                .state(NodeState::visible()),
        );
        let scene = Scene::new("Test", "ayu-dark", root);
        assert_eq!(scene.semantic_nodes().len(), 2);
        assert!(scene.root.find("send").is_some());
        assert!(scene.root.find("missing").is_none());
    }

    #[test]
    fn every_rich_block_has_a_text_fallback() {
        for kind in [
            BlockKind::Math,
            BlockKind::Diagram,
            BlockKind::Image,
            BlockKind::Video,
            BlockKind::Chart,
        ] {
            let fallback = block_fallback(&kind, "source");
            assert_ne!(fallback, "");
            assert!(fallback.contains("source"));
        }
    }
}
