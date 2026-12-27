// The settings every front end shares (crates/core/src/form.rs), drawn from the core's
// description: smart playback, intermissions, subtitle style, download rules, Home, motion.

import PatinaCore
import PlexKit
import SwiftUI

struct SharedSettings: View {
    @Environment(AppStore.self) private var store
    @State private var groups: [FormField.Group] = []

    var body: some View {
        Group {
            ForEach(groups) { g in
                Section(g.title) {
                    ForEach(g.fields) { f in SharedField(field: f, save: save) }
                }
            }
            Section("More") {
                ForEach(store.menu.entries.filter { ["servers", "storage", "sync", "hidden", "diagnostics", "setup"].contains($0.id) }) { e in
                    NavigationLink(value: Route.screen(id: e.id)) {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(e.title)
                            Text(e.about).font(.caption).foregroundStyle(Theme.secondaryText)
                        }
                    }
                }
            }
        }
        .onAppear(perform: reload)
        .onChange(of: store.settings) { reload() }
    }

    private func reload() {
        groups = Commands.form(store.app)
    }

    private func save(_ field: FormField, _ value: JSONValue) {
        do {
            try Commands.setForm(store.app, key: field.key, value: value)
            Haptics.selection()
        } catch {
            store.error(error)
        }
        store.reloadSettings()
        reload()
    }
}

private struct SharedField: View {
    let field: FormField
    let save: (FormField, JSONValue) -> Void
    @State private var draft = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            control
            if !field.help.isEmpty {
                Text(field.help).font(.caption).foregroundStyle(Theme.secondaryText)
            }
        }
    }

    @ViewBuilder
    private var control: some View {
        switch field.control {
        case .toggle:
            Toggle(field.label, isOn: Binding(get: { field.value.boolValue ?? false }, set: { save(field, .bool($0)) }))
        case .choice(let options):
            Picker(field.label, selection: Binding(get: { field.text }, set: { save(field, .string($0)) })) {
                ForEach(options, id: \.self) { o in Text(o.last ?? "").tag(o.first ?? "") }
            }
        case .number(let min, let max, let step, let unit):
            let now = Int(field.value.doubleValue ?? 0)
            Stepper(
                value: Binding(get: { now }, set: { save(field, .number(Double($0))) }), in: min...Swift.max(max, now), step: step
            ) {
                LabeledContent(field.label, value: field.value.isNull ? "Default" : "\(now) \(unit)")
            }
        case .text(let placeholder):
            LabeledContent(field.label) {
                TextField(placeholder, text: $draft)
                    .multilineTextAlignment(.trailing)
                    .autocorrectionDisabled()
                    .onSubmit { save(field, .string(draft)) }
                    .onAppear { draft = field.text }
            }
        }
    }
}
