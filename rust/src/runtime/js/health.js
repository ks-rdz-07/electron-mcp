(() => {
		const electron = (${LOAD_ELECTRON})();
		const { app, BrowserWindow } = electron;

		// Install listeners once
		if (!globalThis.__ELECTRON_HEALTH_WATCHDOG__) {
			globalThis.__ELECTRON_HEALTH_WATCHDOG__ = true;
			globalThis.__ELECTRON_HEALTH_EVENTS__ = { crashes: [], hangs: [] };

			if (app && typeof app.on === 'function') {
				app.on('render-process-gone', (event, webContents, details) => {
					globalThis.__ELECTRON_HEALTH_EVENTS__.crashes.push({
						type: 'render-process-gone',
						details: details ? JSON.parse(JSON.stringify(details)) : null,
						webContentsId: webContents ? webContents.id : null,
						timestamp: Date.now()
					});
				});

				app.on('child-process-gone', (event, details) => {
					globalThis.__ELECTRON_HEALTH_EVENTS__.crashes.push({
						type: 'child-process-gone',
						details: details ? JSON.parse(JSON.stringify(details)) : null,
						timestamp: Date.now()
					});
				});
			}

			if (app && typeof app.on === 'function') {
				app.on('browser-window-created', (e, win) => {
					win.on('unresponsive', () => {
						globalThis.__ELECTRON_HEALTH_EVENTS__.hangs.push({
							windowId: win.id,
							state: 'unresponsive',
							timestamp: Date.now()
						});
					});
					win.on('responsive', () => {
						globalThis.__ELECTRON_HEALTH_EVENTS__.hangs.push({
							windowId: win.id,
							state: 'responsive',
							timestamp: Date.now()
						});
					});
				});
			}

			// Hook existing windows
			if (BrowserWindow && typeof BrowserWindow.getAllWindows === 'function') {
				for (const win of BrowserWindow.getAllWindows()) {
					win.on('unresponsive', () => {
						globalThis.__ELECTRON_HEALTH_EVENTS__.hangs.push({
							windowId: win.id,
							state: 'unresponsive',
							timestamp: Date.now()
						});
					});
					win.on('responsive', () => {
						globalThis.__ELECTRON_HEALTH_EVENTS__.hangs.push({
							windowId: win.id,
							state: 'responsive',
							timestamp: Date.now()
						});
					});
				}
			}
		}

		const mem = process.memoryUsage();
		const windows = (BrowserWindow && typeof BrowserWindow.getAllWindows === 'function')
			? BrowserWindow.getAllWindows().map(w => ({
				id: w.id,
				title: typeof w.getTitle === 'function' ? w.getTitle() : '',
				responsive: typeof w.isDestroyed === 'function' ? !w.isDestroyed() : true
			}))
			: [];

		const events = globalThis.__ELECTRON_HEALTH_EVENTS__ || { crashes: [], hangs: [] };

		return {
			pid: process.pid,
		uptime: Math.round(process.uptime()),
			memory: {
				rssMb: Math.round(mem.rss / (1024 * 1024)),
				heapUsedMb: Math.round(mem.heapUsed / (1024 * 1024)),
				heapTotalMb: Math.round(mem.heapTotal / (1024 * 1024)),
				externalMb: Math.round(mem.external / (1024 * 1024))
			},
		windows,
			crashes: events.crashes.slice(-20),
			hangs: events.hangs.slice(-20)
		};
	})()
