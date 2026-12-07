import type { Metadata } from "next";
import { AnalyticsDashboard } from "./components/AnalyticsDashboard";

export const metadata: Metadata = {
	title: "Analytics | Cap",
};

export default function AnalyticsPage() {
	return <AnalyticsDashboard />;
}
