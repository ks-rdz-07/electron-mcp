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
			if (${SHOW}) {
				try { win.show(); } catch (err) { /* hidden windows still accept focus */ }
			}
			try { win.focus(); } catch (err) { /* headless may refuse focus */ }
			try { if (typeof win.moveTop === "function") win.moveTop(); } catch (err) { /* */ }
			return {
				ok: true,
				id: win.id,
				title: (() => { try { return win.getTitle(); } catch { return ""; } })(),
				focused: (() => { try { return win.isFocused(); } catch { return null; } })(),
				visible: (() => { try { return win.isVisible(); } catch { return null; } })(),
				windowCount: wins.length,
			};
		} catch (err) {
			return { ok: false, error: err && err.message ? err.message : String(err) };
		}
	})()
