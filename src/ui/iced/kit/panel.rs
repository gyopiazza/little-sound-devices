//! A rounded card with an inside stroke that fades down from the top.
//!
//! The stroke is what gives the card its height: solid along the top edge,
//! gone partway down the sides. Both layers are quads, so the card stays in
//! the same draw as the rest of the chrome.

use nice_plug_iced::iced::advanced::layout::{self, Layout};
use nice_plug_iced::iced::advanced::overlay;
use nice_plug_iced::iced::advanced::renderer::{self, Renderer as _};
use nice_plug_iced::iced::advanced::widget::{self, Operation, Tree, Widget};
use nice_plug_iced::iced::advanced::{Clipboard, Shell};
use nice_plug_iced::iced::alignment;
use nice_plug_iced::iced::widget::container;
use nice_plug_iced::iced::{
    self, Background, Border, Element, Event, Length, Padding, Radians, Rectangle, Renderer,
    Shadow, Size, Theme, Vector,
};

use super::tokens::{PALETTE, PANEL_STROKE, PANEL_STROKE_FADE, RADII, SPACE};

/// Wraps `content` in a panel that fills the width and pads by [`SPACE`].
pub(in crate::ui::iced) fn panel<'a, Message>(
    content: impl Into<Element<'a, Message, Theme, Renderer>>,
) -> Element<'a, Message, Theme, Renderer>
where
    Message: 'a,
{
    Panel::new(content).into()
}

/// Wraps `content` in a panel with explicit width and height sizing for bento tiles.
pub(in crate::ui::iced) fn panel_sized<'a, Message>(
    content: impl Into<Element<'a, Message, Theme, Renderer>>,
    width: Length,
    height: Length,
) -> Element<'a, Message, Theme, Renderer>
where
    Message: 'a,
{
    Panel {
        content: content.into(),
        width,
        height,
        padding: Padding::new(SPACE.panel),
    }
    .into()
}

struct Panel<'a, Message> {
    content: Element<'a, Message, Theme, Renderer>,
    width: Length,
    height: Length,
    padding: Padding,
}

impl<'a, Message> Panel<'a, Message> {
    pub(super) fn new(content: impl Into<Element<'a, Message, Theme, Renderer>>) -> Self {
        Self {
            content: content.into(),
            width: Length::Fill,
            height: Length::Shrink,
            padding: Padding::new(SPACE.panel),
        }
    }
}

impl<'a, Message> Widget<Message, Theme, Renderer> for Panel<'a, Message>
where
    Message: 'a,
{
    fn tag(&self) -> widget::tree::Tag {
        self.content.as_widget().tag()
    }

    fn state(&self) -> widget::tree::State {
        self.content.as_widget().state()
    }

    fn children(&self) -> Vec<Tree> {
        self.content.as_widget().children()
    }

    fn diff(&self, tree: &mut Tree) {
        self.content.as_widget().diff(tree);
    }

    fn size(&self) -> Size<Length> {
        Size {
            width: self.width,
            height: self.height,
        }
    }

    fn layout(
        &mut self,
        tree: &mut Tree,
        renderer: &Renderer,
        limits: &layout::Limits,
    ) -> layout::Node {
        container::layout(
            limits,
            self.width,
            self.height,
            f32::INFINITY,
            f32::INFINITY,
            self.padding,
            alignment::Horizontal::Left,
            alignment::Vertical::Top,
            |limits| self.content.as_widget_mut().layout(tree, renderer, limits),
        )
    }

    fn operate(
        &mut self,
        tree: &mut Tree,
        layout: Layout<'_>,
        renderer: &Renderer,
        operation: &mut dyn Operation,
    ) {
        operation.container(None, layout.bounds());
        operation.traverse(&mut |operation| {
            self.content.as_widget_mut().operate(
                tree,
                layout.children().next().unwrap(),
                renderer,
                operation,
            );
        });
    }

    fn update(
        &mut self,
        tree: &mut Tree,
        event: &Event,
        layout: Layout<'_>,
        cursor: iced::mouse::Cursor,
        renderer: &Renderer,
        clipboard: &mut dyn Clipboard,
        shell: &mut Shell<'_, Message>,
        viewport: &Rectangle,
    ) {
        self.content.as_widget_mut().update(
            tree,
            event,
            layout.children().next().unwrap(),
            cursor,
            renderer,
            clipboard,
            shell,
            viewport,
        );
    }

    fn mouse_interaction(
        &self,
        tree: &Tree,
        layout: Layout<'_>,
        cursor: iced::mouse::Cursor,
        viewport: &Rectangle,
        renderer: &Renderer,
    ) -> iced::mouse::Interaction {
        self.content.as_widget().mouse_interaction(
            tree,
            layout.children().next().unwrap(),
            cursor,
            viewport,
            renderer,
        )
    }

    fn draw(
        &self,
        tree: &Tree,
        renderer: &mut Renderer,
        theme: &Theme,
        style: &renderer::Style,
        layout: Layout<'_>,
        cursor: iced::mouse::Cursor,
        viewport: &Rectangle,
    ) {
        let bounds = layout.bounds();
        let Some(_visible) = bounds.intersection(viewport) else {
            return;
        };
        paint(renderer, bounds);
        self.content.as_widget().draw(
            tree,
            renderer,
            theme,
            style,
            layout.children().next().unwrap(),
            cursor,
            viewport,
        );
    }

    fn overlay<'b>(
        &'b mut self,
        tree: &'b mut Tree,
        layout: Layout<'b>,
        renderer: &Renderer,
        viewport: &Rectangle,
        translation: Vector,
    ) -> Option<overlay::Element<'b, Message, Theme, Renderer>> {
        self.content.as_widget_mut().overlay(
            tree,
            layout.children().next().unwrap(),
            renderer,
            viewport,
            translation,
        )
    }
}

impl<'a, Message> From<Panel<'a, Message>> for Element<'a, Message, Theme, Renderer>
where
    Message: 'a,
{
    fn from(panel: Panel<'a, Message>) -> Self {
        Element::new(panel)
    }
}

fn paint(renderer: &mut Renderer, bounds: Rectangle) {
    // The outer quad is the inside stroke composited over the fill. A
    // transparent stroke pixel has to show the fill, not the window, so the
    // gradient runs from the stroke color to the fill color. The inner quad
    // then covers everything except that 1 px ring.
    renderer.fill_quad(
        rounded(bounds, RADII.panel),
        Background::Gradient(iced::Gradient::Linear(panel_shell())),
    );
    let Some(inner) = inner_fill(bounds) else {
        return;
    };
    renderer.fill_quad(
        rounded(inner, inner_radius()),
        Background::Color(PALETTE.surface),
    );
}

fn rounded(bounds: Rectangle, radius: f32) -> renderer::Quad {
    renderer::Quad {
        bounds,
        border: Border::default().rounded(radius),
        shadow: Shadow::default(),
        snap: true,
    }
}

/// The card with the stroke eaten out of it. A card thinner than the stroke
/// keeps the shell only.
pub(super) fn inner_fill(bounds: Rectangle) -> Option<Rectangle> {
    let inset = PANEL_STROKE;
    let width = bounds.width - inset * 2.0;
    let height = bounds.height - inset * 2.0;
    if width <= 0.0 || height <= 0.0 {
        return None;
    }
    Some(Rectangle {
        x: bounds.x + inset,
        y: bounds.y + inset,
        width,
        height,
    })
}

pub(super) fn inner_radius() -> f32 {
    (RADII.panel - PANEL_STROKE).max(0.0)
}

/// Top to bottom. Offset 0 is the stroke. By [`PANEL_STROKE_FADE`] it is the fill.
pub(super) fn panel_shell() -> iced::gradient::Linear {
    iced::gradient::Linear::new(Radians(std::f32::consts::PI))
        .add_stop(0.0, PALETTE.panel_stroke)
        .add_stop(PANEL_STROKE_FADE, PALETTE.surface)
        .add_stop(1.0, PALETTE.surface)
}

#[cfg(test)]
mod tests {
    use nice_plug_iced::iced::{Radians, Rectangle};

    use super::{inner_fill, inner_radius, panel_shell};
    use crate::ui::iced::kit::tokens::{PALETTE, PANEL_STROKE, PANEL_STROKE_FADE, RADII};

    #[test]
    fn the_fill_sits_inside_the_stroke_and_the_corner_shrinks_with_it() {
        let bounds = Rectangle {
            x: 10.0,
            y: 20.0,
            width: 200.0,
            height: 80.0,
        };
        let inner = inner_fill(bounds).unwrap();
        assert_eq!(inner.x, bounds.x + PANEL_STROKE);
        assert_eq!(inner.y, bounds.y + PANEL_STROKE);
        assert_eq!(inner.width, bounds.width - PANEL_STROKE * 2.0);
        assert_eq!(inner.height, bounds.height - PANEL_STROKE * 2.0);
        assert_eq!(inner_radius(), RADII.panel - PANEL_STROKE);
    }

    #[test]
    fn a_card_thinner_than_the_stroke_keeps_the_shell_only() {
        let bounds = Rectangle {
            x: 0.0,
            y: 0.0,
            width: PANEL_STROKE,
            height: 40.0,
        };
        assert!(inner_fill(bounds).is_none());
    }

    #[test]
    fn the_stroke_is_the_light_at_the_top_and_the_fill_further_down() {
        let gradient = panel_shell();
        let stops: Vec<_> = gradient.stops.iter().flatten().collect();
        assert_eq!(stops.len(), 3);
        assert_eq!(stops[0].offset, 0.0);
        assert_eq!(stops[0].color, PALETTE.panel_stroke);
        assert!((stops[1].offset - PANEL_STROKE_FADE).abs() < 1.0e-6);
        assert_eq!(stops[1].color, PALETTE.surface);
        assert_eq!(stops[2].color, PALETTE.surface);
        let bounds = Rectangle {
            x: 0.0,
            y: 0.0,
            width: 100.0,
            height: 80.0,
        };
        let (start, end) = Radians(std::f32::consts::PI).to_distance(&bounds);
        assert!(start.y < end.y);
        assert!((start.x - end.x).abs() < 0.1);
    }
}
