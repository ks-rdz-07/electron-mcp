(() => {
		const electron = (${LOAD_ELECTRON})();
		const { Menu } = electron;
		if (!Menu || typeof Menu.getApplicationMenu !== 'function') return { hasMenu: false, itemCount: 0, items: [] };
		const menu = Menu.getApplicationMenu();
		if (!menu || !menu.items) return { hasMenu: false, itemCount: 0, items: [] };

		function serializeItem(item, parentPath) {
			const label = item.label || item.role || '';
			const currentPath = parentPath ? (parentPath + ' > ' + label) : label;
			const res = {
				label: item.label,
				role: item.role,
				id: item.id,
				type: item.type,
				enabled: item.enabled !== false,
				visible: item.visible !== false,
				checked: Boolean(item.checked),
				accelerator: item.accelerator ? String(item.accelerator) : undefined,
				path: currentPath,
			};
		if (item.submenu && item.submenu.items) {
				res.submenu = item.submenu.items.map(sub => serializeItem(sub, currentPath));
			}
			return res;
		}

		const items = menu.items.map(i => serializeItem(i, ''));
		return { hasMenu: true, itemCount: items.length, items };
	})()
