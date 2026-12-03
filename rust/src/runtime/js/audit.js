(() => {
		try {
			const electron = (${LOAD_ELECTRON})();
			const { app, webContents } = electron;
			const allWc = webContents && typeof webContents.getAllWebContents === "function"
				? webContents.getAllWebContents()
				: [];
			const list = allWc.map((wc) => {
				let prefs = {};
				try {
					if (typeof wc.getLastWebPreferences === "function") {
						prefs = wc.getLastWebPreferences() || {};
					}
				} catch { /* ignore */ }
				const willNavCount = typeof wc.listenerCount === "function" ? wc.listenerCount("will-navigate") : 0;
				const willFrameNavCount = typeof wc.listenerCount === "function" ? wc.listenerCount("will-frame-navigate") : 0;
				const hasWindowOpenHandler = Boolean(
					(wc && (wc._windowOpenHandler || wc._hasWindowOpenHandler))
				);
				return {
					id: wc.id,
					type: typeof wc.getType === "function" ? wc.getType() : "window",
					url: typeof wc.getURL === "function" ? wc.getURL() : "",
					nodeIntegration: Boolean(prefs.nodeIntegration),
					nodeIntegrationInWorker: Boolean(prefs.nodeIntegrationInWorker),
					nodeIntegrationInSubFrames: Boolean(prefs.nodeIntegrationInSubFrames),
					contextIsolation: prefs.contextIsolation !== false,
					sandbox: prefs.sandbox !== false,
					webSecurity: prefs.webSecurity !== false,
					allowRunningInsecureContent: Boolean(prefs.allowRunningInsecureContent),
					experimentalFeatures: Boolean(prefs.experimentalFeatures),
					enableRemoteModule: Boolean(prefs.enableRemoteModule),
					hasWindowOpenHandler,
					willNavigateGuarded: willNavCount > 0 || willFrameNavCount > 0,
				};
			});
			let exePath = "";
			try { exePath = app.getPath("exe"); } catch { /* ignore */ }
			return {
				ok: true,
				isPackaged: app.isPackaged,
				electronVersion: process.versions.electron,
				chromeVersion: process.versions.chrome,
				exePath,
				webContents: list,
			};
		} catch (err) {
			return { ok: false, error: err && err.message ? err.message : String(err) };
		}
	})()
