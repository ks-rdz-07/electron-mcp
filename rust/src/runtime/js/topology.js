(() => {
		try {
			const electron = (${LOAD_ELECTRON})();
			const { app, BrowserWindow } = electron;
			const wcBinding = (() => {
				try { return process._linkedBinding('electron_browser_web_contents'); } catch { return null; }
			})();
			const windows = BrowserWindow.getAllWindows().map((w) => {
				try {
					const wc = w.webContents;
					return {
						id: w.id,
						title: w.getTitle(),
						bounds: w.getBounds(),
						isVisible: w.isVisible(),
						isDestroyed: w.isDestroyed(),
						webContentsId: wc.id,
						url: (() => { try { return wc.getURL(); } catch { return null; } })(),
						osProcessId: (() => { try { return wc.getOSProcessId(); } catch { return null; } })(),
						type: (() => { try { return wc.getType(); } catch { return null; } })(),
						hostWebContentsId: (() => {
							try { return wc.hostWebContents ? wc.hostWebContents.id : null; } catch { return null; }
						})(),
					};
				} catch (err) {
					return { error: err && err.message ? err.message : String(err) };
				}
			});
			let webContents = [];
			if (wcBinding && typeof wcBinding.getAllWebContents === 'function') {
				webContents = wcBinding.getAllWebContents().map((wc) => {
					try {
						return {
							id: wc.id,
							url: (() => { try { return wc.getURL(); } catch { return null; } })(),
							type: (() => { try { return wc.getType(); } catch { return null; } })(),
							osProcessId: (() => { try { return wc.getOSProcessId(); } catch { return null; } })(),
							hostWebContentsId: (() => {
								try { return wc.hostWebContents ? wc.hostWebContents.id : null; } catch { return null; }
							})(),
						};
					} catch (err) {
						return { error: err && err.message ? err.message : String(err) };
					}
				});
			}
			return { ok: true, appName: app.getName(), windows, webContents };
		} catch (err) {
			return { ok: false, error: err && err.message ? err.message : String(err) };
		}
	})()
