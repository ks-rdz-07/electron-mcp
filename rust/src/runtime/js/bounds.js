(() => {
		try {
			const electron = (${LOAD_ELECTRON})();
			const { BrowserWindow } = electron;
			const want = ${WINDOW_ID};
			const wins = BrowserWindow.getAllWindows().filter((w) => w && !w.isDestroyed());
			const win = want == null ? wins[0] : BrowserWindow.fromId(want);
			if (!win || win.isDestroyed()) {
				return { ok: false, error: "No matching BrowserWindow", windowCount: wins.length };
			}
			const next = win.getBounds();
			const patch = ${PATCH};
			for (const key of ["x", "y", "width", "height"]) {
				if (typeof patch[key] === "number") next[key] = patch[key];
			}
			win.setBounds(next);
			return { ok: true, id: win.id, bounds: win.getBounds() };
		} catch (err) {
			return { ok: false, error: err && err.message ? err.message : String(err) };
		}
	})()
