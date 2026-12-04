(async () => {
		try {
			let clipboard = null;
			let nativeImage = null;
			let ClipboardItem = null;
			try {
				// Electron 45 drops the clipboard linked binding and moves main-process clipboard to the async ClipboardItem API.
				const req = typeof require === "function" ? require : process.mainModule && process.mainModule.require.bind(process.mainModule);
				const electron = req("electron");
				clipboard = electron.clipboard;
				nativeImage = electron.nativeImage;
				ClipboardItem = electron.ClipboardItem || null;
			} catch (err) { /* inspect context */ }
			if (!clipboard || typeof clipboard.readText !== "function") {
				try {
					const binding = process._linkedBinding("electron_common_clipboard");
					clipboard = binding && (binding.clipboard || binding);
				} catch (err) { /* */ }
			}
			if (!nativeImage || typeof nativeImage.createFromDataURL !== "function") {
				try {
					const binding = process._linkedBinding("electron_common_native_image");
					nativeImage = binding && (binding.nativeImage || binding);
				} catch (err) { /* */ }
			}
			if (!clipboard || typeof clipboard.readText !== "function") {
				return { ok: false, error: "Electron clipboard is unavailable. start_app with inspectMain: true." };
			}
			const nextText = ${TEXT};
			const nextImage = ${IMAGE};
			if (typeof nextText === "string") await clipboard.writeText(nextText);
			if (typeof nextImage === "string") {
				if (typeof clipboard.writeImage === "function") {
					if (!nativeImage) return { ok: false, error: "Electron nativeImage is unavailable." };
					await clipboard.writeImage(nativeImage.createFromDataURL(nextImage));
				} else if (ClipboardItem) {
					const m = /^data:([^;,]+);base64,(.*)$/.exec(nextImage);
					if (!m) return { ok: false, error: "imageDataUrl must be a base64 data URL." };
					await clipboard.write([new ClipboardItem({ [m[1]]: new Blob([Buffer.from(m[2], "base64")], { type: m[1] }) })]);
				} else {
					return { ok: false, error: "This Electron version has no clipboard image API." };
				}
			}
			let imageDataUrl = "";
			try {
				if (typeof clipboard.readImage === "function") {
					const image = await clipboard.readImage();
					if (image && !image.isEmpty()) imageDataUrl = image.toDataURL();
				} else if (typeof clipboard.read === "function" && ClipboardItem) {
					for (const item of await clipboard.read()) {
						const type = (item.types || []).find((t) => t.startsWith("image/"));
						if (!type) continue;
						const blob = await item.getType(type);
						imageDataUrl = "data:" + type + ";base64," + Buffer.from(await blob.arrayBuffer()).toString("base64");
						break;
					}
				}
			} catch (err) { /* no image on the clipboard */ }
			return { ok: true, text: await clipboard.readText(), imageDataUrl };
		} catch (err) {
			return { ok: false, error: err && err.message ? err.message : String(err) };
		}
	})()
