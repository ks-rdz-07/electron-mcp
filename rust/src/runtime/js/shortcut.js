(() => {
		const electron = (${LOAD_ELECTRON})();
		const { globalShortcut, BrowserWindow } = electron;
		const acc = ${ACCELERATOR};
		const isRegistered = Boolean(globalShortcut && typeof globalShortcut.isRegistered === 'function' && globalShortcut.isRegistered(acc));
		const win = (BrowserWindow && typeof BrowserWindow.getFocusedWindow === 'function') ? (BrowserWindow.getFocusedWindow() || BrowserWindow.getAllWindows()[0]) : null;
		return {
			accelerator: acc,
			registered: isRegistered,
			windowFound: Boolean(win)
		};
	})()
