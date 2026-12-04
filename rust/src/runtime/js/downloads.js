(() => {
		try {
			const electron = (${LOAD_ELECTRON})();
			const { BrowserWindow } = electron;
			const sessions = [];
			const seen = new Set();
			function addSession(session) {
				if (!session || seen.has(session)) return;
				seen.add(session);
				sessions.push(session);
			}
			for (const w of BrowserWindow.getAllWindows()) {
				try { if (w && !w.isDestroyed() && w.webContents) addSession(w.webContents.session); } catch (err) { /* */ }
			}
			try {
				const wcBinding = process._linkedBinding("electron_browser_web_contents");
				const all = wcBinding && wcBinding.getAllWebContents ? wcBinding.getAllWebContents() : [];
				for (const wc of all) {
					try { addSession(wc.session); } catch (err) { /* partition sessions */ }
				}
			} catch (err) { /* binding missing */ }
			if (!sessions.length) {
				return { ok: false, error: "Electron session is unavailable. start_app with inspectMain: true." };
			}
			const dir = ${DIRECTORY};
			const startUrl = ${URL};
			function safeName(name) {
				const base = String(name || "").split(/[\\/]/).pop() || "";
				const cleaned = base.replace(/[^A-Za-z0-9._ -]+/g, "_").replace(/^\.+/, "").trim().slice(0, 180);
				if (!cleaned || !/[A-Za-z0-9]/.test(cleaned)) return "download.bin";
				return cleaned;
			}
			function joinDir(dir, filename) {
				const slash = dir.indexOf("\\") !== -1 && dir.indexOf("/") === -1 ? "\\" : "/";
				return String(dir).replace(/[\\/]+$/, "") + slash + filename;
			}
			if (!global.__EDM_DOWNLOADS__) global.__EDM_DOWNLOADS__ = [];
			if (!global.__EDM_DOWNLOAD_DIR__) global.__EDM_DOWNLOAD_DIR__ = dir;
			if (!global.__EDM_DOWNLOAD_SESSIONS__) global.__EDM_DOWNLOAD_SESSIONS__ = new Set();
			function arm(session) {
				if (global.__EDM_DOWNLOAD_SESSIONS__.has(session)) return;
				global.__EDM_DOWNLOAD_SESSIONS__.add(session);
				session.on("will-download", (_event, item) => {
					const filename = safeName(item.getFilename());
					const savePath = joinDir(global.__EDM_DOWNLOAD_DIR__, filename);
					try { item.setSavePath(savePath); } catch (err) { /* dialog may still show */ }
					const record = {
						filename,
						url: (() => { try { return item.getURL(); } catch { return ""; } })(),
						mimeType: (() => { try { return item.getMimeType(); } catch { return ""; } })(),
						savePath,
						state: "progressing",
						receivedBytes: 0,
						totalBytes: (() => { try { return item.getTotalBytes(); } catch { return 0; } })(),
					};
					global.__EDM_DOWNLOADS__.push(record);
					if (global.__EDM_DOWNLOADS__.length > 50) global.__EDM_DOWNLOADS__.shift();
					item.on("updated", () => {
						try { record.receivedBytes = item.getReceivedBytes(); } catch (err) { /* */ }
						try { record.state = item.getState(); } catch (err) { /* */ }
						try { record.savePath = item.getSavePath() || savePath; } catch (err) { /* */ }
					});
					item.on("done", (_e, state) => {
						record.state = state;
						try { record.receivedBytes = item.getReceivedBytes(); } catch (err) { /* */ }
						try { record.savePath = item.getSavePath() || savePath; } catch (err) { /* */ }
					});
				});
			}
			for (const session of sessions) arm(session);
			let started = false;
			let startError = null;
			if (startUrl) {
				try {
					sessions[0].downloadURL(startUrl);
					started = true;
				} catch (err) {
					startError = err && err.message ? err.message : String(err);
				}
			}
			return {
				ok: startError ? false : true,
				error: startError || undefined,
				directory: global.__EDM_DOWNLOAD_DIR__,
				sessions: sessions.length,
				started,
				downloads: global.__EDM_DOWNLOADS__.slice(),
			};
		} catch (err) {
			return { ok: false, error: err && err.message ? err.message : String(err) };
		}
	})()