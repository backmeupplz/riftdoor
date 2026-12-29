import SwiftUI

struct Home: View {
    @Environment(Model.self) private var model
    @State private var selected: Device.ID?
    @State private var showsAccount = false

    var body: some View {
        NavigationSplitView {
            List(selection: $selected) {
                Section { ThisDevice() }
                #if os(macOS)
                Section { // a sidebar there shows no footers
                    ExitPicker()
                    ExitNote().font(.caption).foregroundStyle(.secondary)
                }
                #else
                Section { ExitPicker() } footer: { ExitNote() }
                #endif
                Section("Devices") {
                    ForEach(model.devices) { DeviceRow(device: $0, selected: $0.id == selected) }
                    if model.devices.isEmpty {
                        if model.tunnel == .on { NoDevices() } else { Text("They show up once you're connected.").foregroundStyle(.secondary) }
                    }
                    if model.account?.status?.strangers.isEmpty == false {
                        Problem(text: "A device is signed in to your account that isn't part of this network. “riftdoor status” on a computer says which one, and what to do.")
                    }
                }
            }
            .navigationTitle("Riftdoor")
            .navigationSplitViewColumnWidth(min: 300, ideal: 340)
            .toolbar {
                ToolbarItem { FeedbackButton() }
                ToolbarItem { Button("Account", systemImage: "person.crop.circle") { showsAccount = true } }
            }
        } detail: {
            NavigationStack {
                if let device = model.devices.first(where: { $0.id == selected }) {
                    DeviceDetail(device: device)
                } else {
                    ContentUnavailableView("Your devices", systemImage: "laptopcomputer.and.iphone", description: Text("Pick one to see its address and how it's connected."))
                }
            }
        }
        .sheet(isPresented: $showsAccount) { AccountSheet().environment(model) }
        .alert("That didn't work", isPresented: Binding { model.problem != nil && !showsAccount } set: { if !$0 { model.problem = nil } }) {} message: {
            Text(model.problem ?? "")
        }
    }
}

private struct ThisDevice: View {
    @Environment(Model.self) private var model

    var body: some View {
        // Its label is a view of its own, since it changes with all traffic. A switch on a Mac that is drawn again during a click
        // stays as it is.
        Toggle(isOn: Binding { model.vpn.on } set: { on in Task { await model.turn(on: on) } }) { ThisDeviceStatus() }
            .toggleStyle(.switch)
            .disabled(model.busy)
    }
}

private struct ThisDeviceStatus: View {
    @Environment(Model.self) private var model

    private var title: LocalizedStringKey {
        switch model.tunnel {
        case .on: "Connected"
        case .connecting: "Connecting…"
        case .off: model.vpn.on ? "No Connection" : "Off"
        }
    }

    private var details: [String] {
        guard model.vpn.on || model.tunnel != .off else { return ["Turn it on to reach your devices."] }
        let status = model.account?.status
        let note = [status?.note ?? ""].filter { !$0.isEmpty }
        return model.tunnel == .on ? [status.map { "\($0.name).rift" }, status?.ip].compactMap { $0 } + note : note
    }

    var body: some View {
        HStack(spacing: 16) {
            Door(open: model.tunnel == .on).frame(height: 64)
            VStack(alignment: .leading, spacing: 2) {
                Text(title).font(.title3).bold()
                ForEach(details, id: \.self) { Text($0).font(.subheadline).foregroundStyle(.secondary) }
            }
        }
        .padding(.vertical, 6)
    }
}

struct ExitPicker: View {
    @Environment(Model.self) private var model

    var body: some View {
        let exits = Set(model.exits.map(\.name)).sorted()
        // Still chosen, though it has left or no longer offers it.
        let missing = model.account?.exit.flatMap { exits.contains($0) ? nil : !$0.isEmpty ? $0 : model.tunnel == .on ? "A removed device" : "Not known yet" }
        ExitMenu(exits: exits, chosen: model.account?.exit, missing: missing, busy: model.busy)
    }
}

/// Apart from the model, which changes with all traffic: a menu that is drawn again while it's open loses the tap.
private struct ExitMenu: View {
    @Environment(Model.self) private var model
    let exits: [String]
    let chosen, missing: String?
    let busy: Bool

    var body: some View {
        Picker("Exit", selection: Binding { chosen } set: { exit in Task { await model.use(exit: exit) } }) {
            Text("None").tag(String?.none)
            ForEach(exits, id: \.self) { Text($0).tag(String?.some($0)) }
            if let missing { Text(missing).tag(chosen) }
        }
        .pickerStyle(.menu)
        .disabled(busy)
    }
}

struct ExitNote: View {
    @Environment(Model.self) private var model

    var body: some View {
        if let exit = model.account?.exit {
            let away = model.account?.status?.exitProblem.isEmpty == false
            if model.vpn.status != .connected || model.tunnel != .on && !away {
                Text("While Riftdoor is connected, all your internet traffic goes out through \(exit.isEmpty ? "it" : exit).")
            } else if model.devices.contains(where: { $0.usingExit && $0.name == exit }) { // not the one before it
                Text("All your internet traffic goes out through \(exit).")
            } else if !away {
                Text("Switching to the exit…")
            } else {
                Text("The exit is away. Your internet traffic waits until it's back, or until you choose None.")
            }
        } else if model.exits.isEmpty {
            Text("An exit sends your internet traffic out for you. To make a computer one, run “sudo riftdoor offer-exit on” there.")
        } else {
            Text("Choose a device to send all your internet traffic out through it.")
        }
    }
}

private struct DeviceRow: View {
    @Environment(\.backgroundProminence) private var prominence
    @Environment(\.colorScheme) private var scheme
    let device: Device
    let selected: Bool

    /// An iPad fills the selected row with the accent color, but goes on with white and gray text, and ours is light in dark mode.
    /// So this row fills itself, and has text to go with it.
    private var onAccent: Color? {
        #if os(iOS)
        if selected, UIDevice.current.userInterfaceIdiom == .pad { return scheme == .dark ? .black : .white }
        #endif
        return nil
    }

    var body: some View {
        HStack(spacing: 12) {
            Circle().fill(device.online ? .green : .secondary.opacity(0.4)).frame(width: 9, height: 9)
                .overlay { if let onAccent { Circle().stroke(onAccent, lineWidth: 1.5) } }
            VStack(alignment: .leading) {
                Text(device.name)
                Text(device.ip).font(.subheadline).foregroundStyle(prominence == .increased || onAccent != nil ? .primary : .secondary).monospacedDigit()
            }
            Spacer()
            if device.exit { Text("Exit").font(.caption).foregroundStyle(.secondary) }
        }
        .foregroundStyle(onAccent.map { AnyShapeStyle($0) } ?? AnyShapeStyle(.foreground))
        .listRowBackground(onAccent.map { _ in RoundedRectangle(cornerRadius: 24).fill(Color.accentColor) })
        .accessibilityElement(children: .combine)
        .accessibilityValue(device.online ? "Online" : "Offline")
        .contextMenu { CopyButtons(device: device) }
    }
}

private struct NoDevices: View {
    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            Text("Nothing else is here yet.")
            Text("Install Riftdoor on another device and log in with the same account.").foregroundStyle(.secondary)
            Link("riftdoor.com", destination: Links.site).foregroundStyle(.tint)
        }
        .padding(.vertical, 4)
    }
}

struct CopyButtons: View {
    let device: Device

    var body: some View {
        Button("Copy \(device.address)", systemImage: "doc.on.doc") { copy(device.address) }
        Button("Copy \(device.ip)", systemImage: "doc.on.doc") { copy(device.ip) }
    }
}

private struct DeviceDetail: View {
    @Environment(Model.self) private var model
    let device: Device

    private var path: LocalizedStringKey {
        let parts = device.path.split(separator: " ") // "direct 1.5 ms", "relay", or nothing
        return switch parts.first {
        case "direct": "Direct, \(parts.suffix(2).joined(separator: " "))"
        case "relay": "Through the server"
        default: "Nothing right now"
        }
    }

    var body: some View {
        Form {
            Section {
                CopyRow(title: "Name", value: device.address)
                CopyRow(title: "Address", value: device.ip)
            }
            Section {
                LabeledContent("Status", value: device.online ? "Online" : "Offline")
                LabeledContent("Connection") { Text(path) }
                LabeledContent("Sent", value: device.sent.formatted(.byteCount(style: .memory, spellsOutZero: false)))
                LabeledContent("Received", value: device.received.formatted(.byteCount(style: .memory, spellsOutZero: false)))
            }
            if device.exit {
                let using = model.account?.exit == device.name
                Section {
                    Button(using ? "Stop Using as Exit" : "Use as Exit") { Task { await model.use(exit: using ? nil : device.name) } }.disabled(model.busy)
                } footer: {
                    Text(using ? "While Riftdoor is connected, all your internet traffic goes out through this device." : "Sends all your internet traffic out through this device.")
                }
            }
        }
        .formStyle(.grouped)
        .navigationTitle(device.name)
        #if os(iOS)
        .navigationBarTitleDisplayMode(.inline)
        #endif
    }
}

private struct CopyRow: View {
    let title: LocalizedStringKey
    let value: String
    @State private var copied = false

    var body: some View {
        LabeledContent(title) {
            HStack {
                Text(value).monospacedDigit().textSelection(.enabled)
                Button("Copy", systemImage: copied ? "checkmark" : "doc.on.doc") {
                    copy(value)
                    copied = true
                }
                .labelStyle(.iconOnly)
                .buttonStyle(.borderless)
                .contentTransition(.symbolEffect(.replace))
            }
        }
        .task(id: copied) {
            guard copied, (try? await Task.sleep(for: .seconds(2))) != nil else { return }
            copied = false
        }
    }
}
