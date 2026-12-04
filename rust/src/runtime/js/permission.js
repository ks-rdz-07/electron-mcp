(async () => {
		try {
			const electron = (${LOAD_ELECTRON})();
			const { BrowserWindow } = electron;
			const permission = ${PERMISSION};
			const grant = ${GRANT};
			const probe = ${PROBE};
			if (!global.__EDM_PERMS__) global.__EDM_PERMS__ = {};
			global.__EDM_PERMS__[permission] = grant;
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
					try { addSession(wc.session); } catch (err) { /* */ }
				}
			} catch (err) { /* */ }
			try {
				const req = process.mainModule && process.mainModule.require;
				if (typeof req === "function") addSession(req("electron").session.defaultSession);
			} catch (err) { /* */ }
			if (!sessions.length) {
				return { ok: false, error: "Electron session is unavailable. start_app with inspectMain: true." };
			}
			function decide(name) {
				const grants = global.__EDM_PERMS__ || {};
				if (Object.prototype.hasOwnProperty.call(grants, name)) return !!grants[name];
				return false;
			}
			for (const session of sessions) {
				if (session.__edmPermArmed) continue;
				session.__edmPermArmed = true;
				if (typeof session.setPermissionCheckHandler === "function") {
					session.setPermissionCheckHandler((_wc, name) => {
						global.__EDM_LAST_PERM__ = name;
						return decide(name);
					});
				}
				if (typeof session.setPermissionRequestHandler === "function") {
					session.setPermissionRequestHandler((_wc, name, callback) => {
						global.__EDM_LAST_PERM__ = name;
						const allow = decide(name);
						try { if (typeof callback === "function") callback(allow); } catch (err) { /* */ }
					});
				}
			}
			let checked = null;
			if (probe) {
				checked = await new Promise((resolve) => {
					let settled = false;
					const done = (value) => { if (!settled) { settled = true; resolve(String(value)); } };
					setTimeout(() => done("timeout"), 2000);
					try {
						const wc = BrowserWindow.getAllWindows().find((w) => w && !w.isDestroyed() && w.webContents).webContents;
						wc.executeJavaScript('navigator.permissions.query({name:' + JSON.stringify(permission) + '}).then((s) => s.state).catch((err) => "query:" + (err && err.message))')
							.then((state) => done(state))
							.catch((err) => done("js:" + (err && err.message)));
					} catch (err) {
						done("main:" + (err && err.message));
					}
				});
			}
			return { ok: true, permission, grant, grants: global.__EDM_PERMS__, sessions: sessions.length, checked };
		} catch (err) {
			return { ok: false, error: err && err.message ? err.message : String(err) };
		}
	})()
