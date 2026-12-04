(() => {
		const store = globalThis.__ELECTRON_MCP_MOCKS__;
		if (!store || !store.calls) return { callCount: 0, calls: [] };
		const key = ${KEY};
		const calls = store.calls.get(key) || [];
		return { callCount: calls.length, calls };
	})()
