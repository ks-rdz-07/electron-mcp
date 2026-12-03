(async () => {
		try {
			const electron = (${LOAD_ELECTRON})();
			const { ipcMain, BrowserWindow } = electron;
			if (!ipcMain) {
				return { ok: false, error: "ipcMain is not available in main process" };
			}
			const channel = ${CHANNEL};
			const args = ${ARGS};
			const handlers = ipcMain._invokeHandlers;
			const win = BrowserWindow && typeof BrowserWindow.getAllWindows === "function"
				? BrowserWindow.getAllWindows()[0]
				: null;
			const fakeEvent = {
				sender: win ? win.webContents : null,
				frameId: 0,
				processId: process.pid,
			};
			if (handlers && typeof handlers.get === "function" && handlers.has(channel)) {
				const handler = handlers.get(channel);
				const res = await handler(fakeEvent, ...args);
				return { ok: true, channel, type: "invoke", result: res };
			}
			if (typeof ipcMain.listenerCount === "function" && ipcMain.listenerCount(channel) > 0) {
				ipcMain.emit(channel, fakeEvent, ...args);
				return { ok: true, channel, type: "event", emitted: true };
			}
			const registered = handlers ? Array.from(handlers.keys()) : [];
			return {
				ok: false,
				error: `No IPC handle or event listener registered for channel "${channel}". Available registered channels: ${registered.join(", ") || "none"}`,
				registeredChannels: registered,
			};
		} catch (err) {
			return { ok: false, error: err && err.message ? err.message : String(err) };
		}
	})()
