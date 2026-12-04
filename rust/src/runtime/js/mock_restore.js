(() => {
		const store = globalThis.__ELECTRON_MCP_MOCKS__;
		if (!store || !store.originals) return { restored: [] };
		const electron = (${LOAD_ELECTRON})();
		const restored = [];

		const wantModule = ${MODULE};
		const wantMethod = ${METHOD};

		for (const [key, orig] of Array.from(store.originals.entries())) {
			const [modName, methodName] = key.split('.');
			if (wantModule && modName !== wantModule) continue;
			if (wantMethod && methodName !== wantMethod) continue;
			if (electron[modName]) {
				if (typeof orig === 'undefined') {
					delete electron[modName][methodName];
				} else {
					electron[modName][methodName] = orig;
				}
				restored.push(key);
			}
			store.originals.delete(key);
			store.calls.delete(key);
		}

		return { restored };
	})()
