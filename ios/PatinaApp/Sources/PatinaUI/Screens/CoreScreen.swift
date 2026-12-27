// A screen the core describes (crates/core/src/screens.rs): posters, rows, a bar chart and a
// heatmap, with buttons the core carries out. Tonight, Statistics, Servers, Storage, the setup
// guide and the player's tracks and timing are all this one view.

import Charts
import PatinaCore
import PlexKit
import SwiftUI

extension AppStore {
    /// The screens of the Discover group.
    var menu: CoreScreen.Menu {
        // Read again when the settings or the session change.
        _ = (settings, session?.serverId)
        return Commands.screenMenu(app)
    }

    /// Carry out an action of a screen, a row or an item's menu, asking first where the core says so.
    /// `opened` shows another screen; without it the app navigates there.
    func run(_ action: CoreScreen.Action, opened: ((String) -> Void)? = nil, changed: @escaping () -> Void = {}) {
        Task {
            if let text = action.confirm {
                guard await confirm(text, action: action.label, danger: true) else { return }
            }
            Haptics.tap()
            do {
                let done = try await Commands.screenAct(app, id: action.id)
                if let text = done.toast { toast(text) }
                if done.reload { changed() }
                if let url = done.url { try await host.openUrl(url) }
                if let screen = done.screen {
                    if screen == "home" {
                        sheet = nil
                        navigate(to: .home)
                    } else if let opened {
                        opened(screen)
                    } else {
                        navigate(to: .screen(id: screen))
                    }
                }
                if done.reload { reloadSettings() }
            } catch is CancellationError {
            } catch {
                self.error(error)
            }
        }
    }
}

struct CoreScreenView: View {
    let id: String
    /// In a sheet, screens open in place of this one.
    var opened: ((String) -> Void)?

    @Environment(AppStore.self) private var store
    @Environment(\.horizontalSizeClass) private var sizeClass
    @State private var screen = Loader<CoreScreen>()
    @State private var loadingMore = false

    var body: some View {
        ScrollView {
            LazyVStack(alignment: .leading, spacing: 26) {
                if let s = screen.value {
                    if let error = screen.error {
                        StaleBanner(error: error) { screen.reload() }.padding(.horizontal, margin)
                    }
                    if let subtitle = s.subtitle {
                        Text(subtitle).font(.subheadline).foregroundStyle(Theme.secondaryText).padding(.horizontal, margin)
                    }
                    if !s.actions.isEmpty { buttons(s.actions).padding(.horizontal, margin) }
                    ForEach(Array(s.sections.enumerated()), id: \.offset) { _, section in
                        self.section(section)
                    }
                } else if let error = screen.error {
                    StatusView(error: error) { screen.reload() }
                } else {
                    ProgressView().frame(maxWidth: .infinity).padding(.top, 80)
                }
            }
            .padding(.vertical, 12)
        }
        .background(Theme.background)
        .navigationTitle(screen.value?.title ?? store.menu.entries.first { $0.id == id }?.title ?? "")
        .refreshable { await screen.refresh() }
        .task(id: "\(id):\(store.revision):\(store.scope)") {
            await screen.load { try await Commands.screen(store.app, id: id) }
        }
    }

    private var margin: CGFloat { Theme.margin(sizeClass) }

    private func act(_ action: CoreScreen.Action) {
        store.run(action, opened: opened) { screen.reload() }
    }

    // MARK: Sections

    @ViewBuilder
    private func section(_ s: CoreScreen.Section) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            if case .shelf(let cards, _) = s.body, !s.title.isEmpty {
                head(s)
                shelf(cards)
            } else {
                if !s.title.isEmpty { head(s) }
                Group {
                    if s.title.isEmpty, !s.actions.isEmpty { buttons(s.actions) }
                    if let note = s.note { Text(note).font(.subheadline).foregroundStyle(Theme.secondaryText) }
                    switch s.body {
                    case .shelf(let cards, let more): grid(cards, more: more)
                    case .rows(let rows): rowList(rows)
                    case .bars(let bars): BarChart(bars: bars)
                    case .days(let days): Heatmap(days: days)
                    }
                }
                .padding(.horizontal, margin)
            }
        }
    }

    @ViewBuilder
    private func head(_ s: CoreScreen.Section) -> some View {
        SectionHeader(s.title).accessibilityAddTraits(.isHeader)
        if !s.actions.isEmpty { buttons(s.actions).padding(.horizontal, margin) }
    }

    private func buttons(_ actions: [CoreScreen.Action]) -> some View {
        ScrollView(.horizontal) {
            HStack(spacing: 8) {
                ForEach(actions) { a in
                    Button(a.label) { act(a) }
                        .buttonStyle(.bordered)
                        .buttonBorderShape(.capsule)
                        .tint(a.selected ? store.accent : .gray)
                        .accessibilityAddTraits(a.selected ? .isSelected : [])
                }
            }
        }
        .scrollIndicators(.hidden)
        .font(.subheadline.weight(.medium))
    }

    /// A row of posters, each with why it is there.
    private func shelf(_ cards: [CoreScreen.Card]) -> some View {
        let shape = PlexUI.commonShape(cards.map(\.item))
        return ScrollView(.horizontal) {
            LazyHStack(alignment: .top, spacing: 12) {
                ForEach(Array(cards.enumerated()), id: \.offset) { _, c in
                    card(c, shape: shape).frame(width: cardWidth(shape, sizeClass))
                }
            }
        }
        .scrollIndicators(.hidden)
        .contentMargins(.horizontal, margin, for: .scrollContent)
    }

    private func grid(_ cards: [CoreScreen.Card], more: String?) -> some View {
        LazyVGrid(columns: cardColumns(.poster, sizeClass), spacing: 22) {
            ForEach(Array(cards.enumerated()), id: \.offset) { _, c in card(c, shape: .poster) }
            if let more {
                ProgressView().frame(height: 60).onAppear { loadMore(more) }
            }
        }
    }

    private func card(_ c: CoreScreen.Card, shape: CardShape) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Card(c.item, shape: shape)
            if !c.note.isEmpty {
                Text(c.note).font(.caption2).foregroundStyle(store.accent).lineLimit(2)
            }
        }
        .accessibilityElement(children: .combine)
    }

    /// Append the next page of posters.
    private func loadMore(_ next: String) {
        guard !loadingMore else { return }
        loadingMore = true
        Task {
            defer { loadingMore = false }
            do {
                let page = try await Commands.screen(store.app, id: next)
                guard var shown = screen.value else { return }
                for s in page.sections {
                    guard case .shelf(let added, let more) = s.body,
                        let at = shown.sections.firstIndex(where: { if case .shelf(_, next?) = $0.body { true } else { false } }),
                        case .shelf(let cards, _) = shown.sections[at].body
                    else { continue }
                    shown.sections[at].body = .shelf(cards: cards + added, more: more)
                    screen.set(shown)
                    return
                }
            } catch {
                store.error(error)
            }
        }
    }

    private func rowList(_ rows: [CoreScreen.Row]) -> some View {
        VStack(spacing: 0) {
            ForEach(Array(rows.enumerated()), id: \.offset) { i, r in
                if i > 0 { Divider().overlay(Theme.hairline) }
                row(r)
            }
        }
        .panel()
    }

    @ViewBuilder
    private func row(_ r: CoreScreen.Row) -> some View {
        HStack(spacing: 12) {
            Group {
                if let item = r.item {
                    Button { store.navigate(to: PlexUI.route(item)) } label: { rowText(r) }.buttonStyle(.plain)
                } else if let first = r.actions.first, r.actions.count == 1 {
                    Button { act(first) } label: { rowText(r) }.buttonStyle(.plain).accessibilityHint(first.label)
                } else {
                    rowText(r)
                }
            }
            if r.actions.count > 1 || (r.item != nil && !r.actions.isEmpty) {
                Menu {
                    ForEach(r.actions) { a in
                        Button { act(a) } label: {
                            if a.selected { Label(a.label, systemImage: "checkmark") } else { Text(a.label) }
                        }
                    }
                } label: {
                    Image(systemName: "ellipsis").frame(width: 44, height: 44).contentShape(.rect)
                }
                .accessibilityLabel("Actions for \(r.label)")
            }
        }
        .padding(.leading, 14)
        .padding(.trailing, r.actions.count > 1 ? 2 : 14)
    }

    private func rowText(_ r: CoreScreen.Row) -> some View {
        VStack(alignment: .leading, spacing: 5) {
            HStack(alignment: .firstTextBaseline) {
                Text(r.label).font(.subheadline.weight(.medium))
                Spacer(minLength: 12)
                Text(r.value).font(.subheadline.monospacedDigit()).foregroundStyle(tint(r.tone))
            }
            if !r.detail.isEmpty {
                Text(r.detail).font(.caption).foregroundStyle(Theme.secondaryText).fixedSize(horizontal: false, vertical: true)
            }
            if let f = r.fraction {
                ProgressView(value: min(max(f, 0), 1)).accessibilityHidden(true)
            }
        }
        .padding(.vertical, 11)
        .frame(minHeight: 44)
        .contentShape(.rect)
        .accessibilityElement(children: .combine)
    }

    private func tint(_ tone: CoreScreen.Tone) -> Color {
        switch tone {
        case .plain: Theme.secondaryText
        case .good: .green
        case .warning: .orange
        case .bad: Theme.danger
        }
    }
}

/// Hours per day, month or year.
private struct BarChart: View {
    let bars: [CoreScreen.Bar]
    @Environment(AppStore.self) private var store

    var body: some View {
        Chart(Array(bars.enumerated()), id: \.offset) { _, bar in
            BarMark(x: .value("When", bar.label), y: .value("Hours", bar.hours))
                .foregroundStyle(store.accent)
                .accessibilityLabel(bar.label)
                .accessibilityValue(hours(bar.hours))
        }
        .chartXAxis { AxisMarks(values: .automatic(desiredCount: 6)) { AxisValueLabel() } }
        .frame(height: 180)
        .padding(14)
        .panel()
    }
}

private func hours(_ h: Double) -> String {
    h.formatted(.number.precision(.fractionLength(0...1))) + " hours"
}

/// One square per day, a column per week.
private struct Heatmap: View {
    let days: [CoreScreen.Bar]
    @Environment(AppStore.self) private var store

    var body: some View {
        let most = max(days.map(\.hours).max() ?? 0, 0.1)
        ScrollView(.horizontal) {
            LazyHGrid(rows: Array(repeating: GridItem(.fixed(13), spacing: 3), count: 7), spacing: 3) {
                ForEach(Array(days.enumerated()), id: \.offset) { _, d in
                    RoundedRectangle(cornerRadius: 3)
                        .fill(d.hours > 0 ? store.accent.opacity(0.25 + 0.75 * min(d.hours / most, 1)) : Theme.raised)
                        .frame(width: 13, height: 13)
                        .accessibilityLabel(d.label)
                        .accessibilityValue(hours(d.hours))
                        .accessibilityHidden(d.hours == 0)
                }
            }
            .frame(height: 7 * 16)
            .padding(14)
        }
        .defaultScrollAnchor(.trailing)
        .scrollIndicators(.hidden)
        .panel()
    }
}

/// A core screen in a sheet, with its own stack: the setup guide, diagnostics before sign-in,
/// and what plays now.
struct CoreScreenSheet: View {
    let id: String
    @Environment(\.dismiss) private var dismiss
    @State private var path: [String] = []

    var body: some View {
        NavigationStack(path: $path) {
            page(id)
                .navigationDestination(for: String.self) { page($0) }
                .toolbar {
                    ToolbarItem(placement: .confirmationAction) { Button("Close") { dismiss() } }
                }
        }
        .presentationDragIndicator(.visible)
    }

    private func page(_ id: String) -> some View {
        CoreScreenView(id: id) { path.append($0) }
            .toolbarTitleDisplayMode(.inline)
    }
}
