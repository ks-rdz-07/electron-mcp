(() => {
		try {
			const electron = (${LOAD_ELECTRON})();
			const { app, BrowserWindow } = electron;
			const url = ${URL};
			const channel = ${CHANNEL};
			const delivered = [];
			try {
				const listeners = app.emit("open-url", { preventDefault() {} }, url);
				delivered.push({ event: "open-url", listeners: !!listeners });
			} catch (err) {
				delivered.push({ event: "open-url", error: err && err.message ? err.message : String(err) });
			}
			try {
				const listeners = app.emit("second-instance", {}, [process.execPath, url], process.cwd());
				delivered.push({ event: "second-instance", listeners: !!listeners });
			} catch (err) {
				delivered.push({ event: "second-instance", error: err && err.message ? err.message : String(err) });
			}
			const wins = BrowserWindow.getAllWindows().filter((w) => w && !w.isDestroyed());
			if (channel && wins[0]) {
				try {
					wins[0].webContents.send(channel, url);
					delivered.push({ event: "ipc", channel });
				} catch (err) {
					delivered.push({ event: "ipc", error: err && err.message ? err.message : String(err) });
				}
			}
			return {
				ok: true,
				url,
				windowCount: wins.length,
				delivered,
				recorded: global.__LAST_DEEP_LINK__ || null,
			};
		} catch (err) {
			return { ok: false, error: err && err.message ? err.message : String(err) };
		}
	})()
