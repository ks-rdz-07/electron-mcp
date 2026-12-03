(() => {
		const syn = (v) => {
			try { return JSON.parse(JSON.stringify(v)); } catch { return String(v); }
		};
		try {
			const electron = (${LOAD_ELECTRON})();
			const { app, BrowserWindow } = electron;
			const windows = BrowserWindow.getAllWindows().map((w) => {
				try {
					return {
						id: w.id,
						title: w.getTitle(),
						url: (() => { try { return w.webContents.getURL(); } catch { return null; } })(),
						bounds: w.getBounds(),
						isVisible: w.isVisible(),
						isFocused: w.isFocused(),
						isMinimized: w.isMinimized(),
						isDestroyed: w.isDestroyed(),
					};
				} catch (err) {
					return { error: err && err.message ? err.message : String(err) };
				}
			});
			const paths = {};
			for (const name of ['home','appData','userData','sessionData','temp','exe','desktop','documents','downloads','music','pictures','videos','recent','logs','crashDumps']) {
				try { paths[name] = app.getPath(name); } catch { /* skip */ }
			}
			return {
				ok: true,
				versions: syn(process.versions),
				app: {
					name: app.getName(),
					version: app.getVersion(),
					locale: app.getLocale(),
					isReady: app.isReady(),
					isPackaged: app.isPackaged,
				},
				paths,
				metrics: syn(typeof app.getAppMetrics === 'function' ? app.getAppMetrics() : []),
				windows,
			};
		} catch (err) {
			return { ok: false, error: err && err.message ? err.message : String(err) };
		}
	})()
