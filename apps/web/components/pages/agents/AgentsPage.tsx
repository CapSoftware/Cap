import { htMono, htSans, htSerif } from "@/components/pages/HomeTwo/fonts";
import { FADE_CSS } from "@/components/pages/HomeTwo/showcase/layout";
import { CREAM, grainBg, SHELL } from "@/components/pages/HomeTwo/theme";
import { Examples } from "./Examples";
import { Faq } from "./Faq";
import { FinalCta } from "./FinalCta";
import { Harnesses } from "./Harnesses";
import { Hero } from "./Hero";
import { RecordYourself } from "./RecordYourself";
import { Safety } from "./Safety";
import { SetupPrompt } from "./SetupPrompt";

export const AgentsPage = () => (
	<div
		data-header-flat
		className={`${htSans.className} ${htSans.variable} ${htSerif.variable} ${htMono.variable} text-[#111111]`}
		style={grainBg(SHELL)}
	>
		<style>{FADE_CSS}</style>
		<div className="px-2.5 pb-2.5 pt-[68px] sm:px-5 sm:pb-4 lg:px-8 lg:pt-[76px]">
			<div
				className="rounded-[24px] shadow-[0_0_0_1px_rgba(17,17,17,0.045)]"
				style={grainBg(CREAM)}
			>
				<Hero />
				<SetupPrompt />
				<Examples />
				<Harnesses />
				<Safety />
				<RecordYourself />
				<Faq />
				<FinalCta />
			</div>
		</div>
	</div>
);
