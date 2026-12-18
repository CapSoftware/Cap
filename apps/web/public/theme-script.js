(() => {
	var cookie = (() => {
		if (!document.cookie) return undefined;
		var match = document.cookie.match(/\W?theme=(\w+)/);
		return match ? match[1] : undefined;
	})();

	var pathname = window.location.pathname;
	// Only the app surfaces follow the theme setting. Share pages (/s/) and the
	// site stay light for every viewer, so they never get the class.
	var isDashboardPath =
		pathname.indexOf("/dashboard") === 0 ||
		pathname.indexOf("/login") === 0 ||
		pathname.indexOf("/signup") === 0 ||
		pathname.indexOf("/verify-otp") === 0 ||
		pathname.indexOf("/invite/") === 0 ||
		pathname.indexOf("/onboarding") === 0;
	var applyTheme = () => {
		var theme =
			cookie ||
			(window.matchMedia &&
			window.matchMedia("(prefers-color-scheme: dark)").matches
				? "dark"
				: "light");
		document.body.classList.add(theme);
		var meta = document.querySelector("meta[name=theme-color]");
		if (meta)
			meta.setAttribute("content", theme === "dark" ? "#111111" : "#ffffff");
	};

	if (isDashboardPath) {
		if (document.body) {
			applyTheme();
		} else {
			window.addEventListener("DOMContentLoaded", applyTheme, { once: true });
		}
	}
})();
