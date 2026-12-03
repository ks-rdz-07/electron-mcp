(() => {
	const syn = (v) => {
		try {
			const s = JSON.stringify(v);
			return s.length > 400 ? s.slice(0, 400) + '…' : s;
		} catch { return String(v); }
	};
	try {
		const electron = (${LOAD_ELECTRON})();
		const { ipcMain, BrowserWindow, app } = electron;
		if (global.__electronMcpIpcTapInstalled) {
			return { ok: true, already: true, count: (global.__electronMcpIpcLog || []).length };
		}
		// Mark installed first so a partial failure cannot stack app.on listeners.
		global.__electronMcpIpcTapInstalled = true;
		global.__electronMcpIpcLog = global.__electronMcpIpcLog || [];
		const push = (entry) => {
			try {
				global.__electronMcpIpcLog.push(entry);
				if (global.__electronMcpIpcLog.length > 500) global.__electronMcpIpcLog.shift();
			} catch { /* ignore */ }
		};
		const wrapSend = (wc) => {
			try {
				if (!wc || wc.__electronMcpIpcWrapped) return;
				wc.__electronMcpIpcWrapped = true;
				const orig = wc.send.bind(wc);
				wc.send = (channel, ...args) => {
					push({ timestamp: new Date().toISOString(), direction: 'main->renderer', channel: String(channel), argsPreview: syn(args) });
					return orig(channel, ...args);
				};
				wc.on('ipc-message', (_e, channel, ...args) => {
					push({ timestamp: new Date().toISOString(), direction: 'renderer->main', channel: String(channel), argsPreview: syn(args) });
				});
				wc.on('ipc-message-sync', (_e, channel, ...args) => {
					push({ timestamp: new Date().toISOString(), direction: 'renderer->main', channel: String(channel), argsPreview: syn(args) });
				});
			} catch { /* ignore per-contents failures */ }
		};
		for (const w of BrowserWindow.getAllWindows()) wrapSend(w.webContents);
		app.on('web-contents-created', (_e, wc) => wrapSend(wc));
		// ipcMain is often unavailable on the inspect browser_init context —
		// webContents hooks above still cover send / ipc-message traffic.
		if (ipcMain && typeof ipcMain.handle === 'function') {
			const origHandle = ipcMain.handle.bind(ipcMain);
			ipcMain.handle = (channel, listener) => {
				return origHandle(channel, async (event, ...args) => {
					push({ timestamp: new Date().toISOString(), direction: 'handle', channel: String(channel), argsPreview: syn(args) });
					return listener(event, ...args);
				});
			};
		}
		return { ok: true, already: false, count: 0, ipcMainWrapped: Boolean(ipcMain) };
	} catch (err) {
		global.__electronMcpIpcTapInstalled = false;
		return { ok: false, error: err && err.message ? err.message : String(err) };
	}
})()
