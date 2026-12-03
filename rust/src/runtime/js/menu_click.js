(() => {
		const electron = (${LOAD_ELECTRON})();
		const { Menu, BrowserWindow } = electron;
		if (!Menu || typeof Menu.getApplicationMenu !== 'function') throw new Error("Electron Menu module unavailable in this process");
		const menu = Menu.getApplicationMenu();
		if (!menu || !menu.items) throw new Error("No application menu found in active Electron app");

		const targetPath = ${PATH};
		const targetId = ${ID};
		const targetRole = ${ROLE};

		function findItem(items, parentPath) {
			for (const item of items) {
				const label = item.label || item.role || '';
				const currentPath = parentPath ? (parentPath + ' > ' + label) : label;
				if (
					(targetPath && (currentPath.toLowerCase() === targetPath.toLowerCase() || label.toLowerCase() === targetPath.toLowerCase())) ||
					(targetId && item.id === targetId) ||
					(targetRole && item.role && item.role.toLowerCase() === targetRole.toLowerCase())
				) {
					return { item, path: currentPath };
				}
				if (item.submenu && item.submenu.items) {
					const found = findItem(item.submenu.items, currentPath);
					if (found) return found;
				}
			}
			return null;
		}

		const match = findItem(menu.items, '');
		if (!match) {
			throw new Error("Menu item not found for path/id/role: " + (targetPath || targetId || targetRole));
		}
		if (match.item.enabled === false) {
			throw new Error("Menu item is disabled: " + match.path);
		}

		const focusedWindow = (BrowserWindow && typeof BrowserWindow.getFocusedWindow === 'function') ? (BrowserWindow.getFocusedWindow() || BrowserWindow.getAllWindows()[0]) : null;
		if (typeof match.item.click === 'function') {
			match.item.click(match.item, focusedWindow, {});
		}
		return { clicked: true, path: match.path, role: match.item.role, id: match.item.id };
	})()
