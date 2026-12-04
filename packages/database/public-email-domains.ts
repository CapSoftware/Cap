// Vendored from https://github.com/microlinkhq/free-email-domains (MIT).
import FREE_EMAIL_DOMAINS from "./auth/free-email-domains.json";

const PUBLIC_EMAIL_DOMAINS = new Set([
	"126.com",
	"139.com",
	"163.com",
	"188.com",
	"21cn.com",
	"8alias.com",
	"8shield.net",
	"aim.com",
	"aleeas.com",
	"aliyun.com",
	"aol.co.uk",
	"aol.com",
	"aol.de",
	"aol.fr",
	"atomicmail.io",
	"att.net",
	"bellsouth.net",
	"bk.ru",
	"bluewin.ch",
	"bol.com.br",
	"btinternet.com",
	"charter.net",
	"comcast.net",
	"cox.net",
	"daum.net",
	"duck.com",
	"earthlink.net",
	"email.com",
	"fastmail.com",
	"fastmail.fm",
	"foxmail.com",
	"free.fr",
	"freenet.de",
	"gmail.com",
	"gmx.at",
	"gmx.ch",
	"gmx.co.uk",
	"gmx.com",
	"gmx.de",
	"gmx.fr",
	"gmx.net",
	"gmx.us",
	"googlemail.com",
	"hanmail.net",
	"hey.com",
	"hotmail.be",
	"hotmail.ca",
	"hotmail.co.jp",
	"hotmail.co.uk",
	"hotmail.com",
	"hotmail.com.ar",
	"hotmail.com.br",
	"hotmail.de",
	"hotmail.es",
	"hotmail.fr",
	"hotmail.it",
	"hotmail.nl",
	"hushmail.com",
	"icloud.com",
	"inbox.ru",
	"kakao.com",
	"keemail.me",
	"laposte.net",
	"libero.it",
	"list.ru",
	"live.ca",
	"live.co.uk",
	"live.com",
	"live.com.au",
	"live.de",
	"live.fr",
	"live.it",
	"live.jp",
	"live.nl",
	"mac.com",
	"mail.com",
	"mail.de",
	"mail.ru",
	"mailbox.org",
	"me.com",
	"mozmail.com",
	"msn.com",
	"nate.com",
	"naver.com",
	"o2.pl",
	"onet.pl",
	"orange.fr",
	"outlook.co.uk",
	"outlook.com",
	"outlook.com.au",
	"outlook.com.br",
	"outlook.de",
	"outlook.es",
	"outlook.fr",
	"outlook.in",
	"outlook.it",
	"outlook.jp",
	"passinbox.com",
	"passmail.com",
	"passmail.net",
	"pm.me",
	"posteo.de",
	"posteo.net",
	"privaterelay.appleid.com",
	"proton.me",
	"protonmail.ch",
	"protonmail.com",
	"qq.com",
	"rambler.ru",
	"rediffmail.com",
	"relay.firefox.com",
	"rocketmail.com",
	"sbcglobal.net",
	"seznam.cz",
	"sfr.fr",
	"shaw.ca",
	"silomails.com",
	"simplelogin.co",
	"simplelogin.com",
	"simplelogin.fr",
	"sina.cn",
	"sina.com",
	"skynet.be",
	"slmail.me",
	"sohu.com",
	"t-online.de",
	"telenet.be",
	"tom.com",
	"tuta.com",
	"tuta.io",
	"tutamail.com",
	"tutanota.com",
	"tutanota.de",
	"uol.com.br",
	"verizon.net",
	"virgilio.it",
	"wanadoo.fr",
	"web.de",
	"windowslive.com",
	"wp.pl",
	"ya.ru",
	"yahoo.ca",
	"yahoo.co.id",
	"yahoo.co.in",
	"yahoo.co.jp",
	"yahoo.co.uk",
	"yahoo.com",
	"yahoo.com.ar",
	"yahoo.com.au",
	"yahoo.com.br",
	"yahoo.com.mx",
	"yahoo.com.sg",
	"yahoo.com.tw",
	"yahoo.com.vn",
	"yahoo.de",
	"yahoo.es",
	"yahoo.fr",
	"yahoo.in",
	"yahoo.it",
	"yandex.by",
	"yandex.com",
	"yandex.kz",
	"yandex.ru",
	"yandex.ua",
	"yeah.net",
	"ymail.com",
	"zoho.com",
	"zoho.in",
	"zohomail.com",
]);

const FREE_EMAIL_DOMAIN_SET: ReadonlySet<string> = new Set(FREE_EMAIL_DOMAINS);

const INSTITUTION_LABELS = new Set([
	"edu",
	"gob",
	"gouv",
	"gov",
	"govt",
	"k12",
	"mil",
]);

function getEmailDomain(email: string) {
	const normalized = email.trim().toLowerCase();
	const at = normalized.lastIndexOf("@");
	if (at < 1 || at === normalized.length - 1) return null;
	return normalized.slice(at + 1);
}

export function isPublicEmailDomain(domain: string) {
	const normalized = domain.trim().toLowerCase();
	return (
		PUBLIC_EMAIL_DOMAINS.has(normalized) ||
		FREE_EMAIL_DOMAIN_SET.has(normalized)
	);
}

export function isInstitutionDomain(domain: string) {
	const labels = domain.split(".");
	return labels.some(
		(label, index) =>
			INSTITUTION_LABELS.has(label) ||
			(label === "ac" && index < labels.length - 1),
	);
}

export function storedEmailDomain(email: string) {
	const domain = email.slice(email.lastIndexOf("@") + 1);
	let start = 0;
	let end = domain.length;
	while (start < end && domain[start] === " ") start++;
	while (end > start && domain[end - 1] === " ") end--;
	return domain.slice(start, end).toLowerCase();
}

export function workEmailDomain(domain: string) {
	if (!domain || !domain.includes(".") || /\s/.test(domain)) return null;
	if (isPublicEmailDomain(domain) || isInstitutionDomain(domain)) return null;
	return domain;
}

export function sharesInviterCompanyDomain(
	inviterEmail: string | null | undefined,
	inviteeEmail: string,
) {
	if (!inviterEmail) return false;
	const inviterDomain = getEmailDomain(inviterEmail);
	const inviteeDomain = getEmailDomain(inviteeEmail);
	return (
		inviterDomain !== null &&
		inviterDomain === inviteeDomain &&
		!isPublicEmailDomain(inviterDomain)
	);
}

export function isWorkEmail(email: string) {
	const domain = getEmailDomain(email);
	return domain !== null && !isPublicEmailDomain(domain);
}
