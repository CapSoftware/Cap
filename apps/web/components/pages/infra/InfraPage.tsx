import { Agent } from "./Agent";
import { Faq } from "./Faq";
import { FinalCta } from "./FinalCta";
import { Hero } from "./Hero";
import { Performance } from "./Performance";
import { Pipeline } from "./Pipeline";
import { Platform } from "./Platform";
import { Pricing } from "./Pricing";
import { ProCredit } from "./ProCredit";
import { Video } from "./Video";

export const InfraPage = () => (
	<main>
		<Hero />
		<Agent />
		<Performance />
		<Video />
		<Platform />
		<Pipeline />
		<Pricing />
		<ProCredit />
		<Faq />
		<FinalCta />
	</main>
);
