import SwiftUI

// iOS 16 support (owner decision 28 Nov 2026: the iPhone and iPad app run on iOS 16 and
// later). Each modifier below is the iOS 17 API where it exists, and on iOS 16 the
// nearest earlier one, so the screens read the same on both. The Mac app (macOS 14) always
// takes the newer path.

public extension View {
    /// `onChange(of:)` with no arguments: the iOS 17 form, else the iOS 14 one.
    @ViewBuilder
    func mgOnChange<V: Equatable>(of value: V, initial: Bool = false, _ action: @escaping () -> Void) -> some View {
        if #available(iOS 17.0, macOS 14.0, *) {
            onChange(of: value, initial: initial) { action() }
        } else {
            onChange(of: value) { _ in action() }
                .onAppear { if initial { action() } }
        }
    }

    /// `onChange(of:)` with the old and new values. On iOS 16 the old value is the one
    /// this modifier saw last (the iOS 14 form gives only the new one).
    func mgOnChange<V: Equatable>(of value: V, initial: Bool = false,
                                  _ action: @escaping (_ old: V, _ new: V) -> Void) -> some View {
        modifier(OnChangeWithOld(value: value, initial: initial, action: action))
    }

    /// Bounces only when the content is larger than the scroll view (iOS 16.4 and later);
    /// earlier, the system's default bounce.
    @ViewBuilder
    func mgScrollBounceBasedOnSize() -> some View {
        if #available(iOS 16.4, macOS 13.3, *) {
            scrollBounceBehavior(.basedOnSize)
        } else {
            self
        }
    }

    /// Where a scroll view starts (iOS 17 and later); earlier, at its top leading corner,
    /// which is where these scroll views start anyway.
    @ViewBuilder
    func mgDefaultScrollAnchor(_ anchor: UnitPoint) -> some View {
        if #available(iOS 17.0, macOS 14.0, *) {
            defaultScrollAnchor(anchor)
        } else {
            self
        }
    }
}

private struct OnChangeWithOld<V: Equatable>: ViewModifier {
    let value: V
    let initial: Bool
    let action: (V, V) -> Void
    @State private var last: V?

    func body(content: Content) -> some View {
        if #available(iOS 17.0, macOS 14.0, *) {
            content.onChange(of: value, initial: initial) { old, new in action(old, new) }
        } else {
            content
                .onAppear {
                    last = value
                    if initial { action(value, value) }
                }
                .onChange(of: value) { new in
                    let old = last ?? new
                    last = new
                    action(old, new)
                }
        }
    }
}
