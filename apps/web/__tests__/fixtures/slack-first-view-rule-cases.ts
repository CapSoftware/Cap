export type SlackRuleCase = {
	pauseSlackFirstView: boolean | undefined;
	pauseViews: boolean;
	pauseAnonViews: boolean;
	slackOn: boolean;
};

export const SLACK_RULE_CASES: SlackRuleCase[] = [
	{
		pauseSlackFirstView: undefined,
		pauseViews: false,
		pauseAnonViews: false,
		slackOn: true,
	},
	{
		pauseSlackFirstView: undefined,
		pauseViews: true,
		pauseAnonViews: false,
		slackOn: false,
	},
	{
		pauseSlackFirstView: undefined,
		pauseViews: false,
		pauseAnonViews: true,
		slackOn: false,
	},
	{
		pauseSlackFirstView: undefined,
		pauseViews: true,
		pauseAnonViews: true,
		slackOn: false,
	},
	{
		pauseSlackFirstView: false,
		pauseViews: false,
		pauseAnonViews: false,
		slackOn: true,
	},
	{
		pauseSlackFirstView: false,
		pauseViews: true,
		pauseAnonViews: false,
		slackOn: true,
	},
	{
		pauseSlackFirstView: false,
		pauseViews: false,
		pauseAnonViews: true,
		slackOn: true,
	},
	{
		pauseSlackFirstView: false,
		pauseViews: true,
		pauseAnonViews: true,
		slackOn: true,
	},
	{
		pauseSlackFirstView: true,
		pauseViews: false,
		pauseAnonViews: false,
		slackOn: false,
	},
	{
		pauseSlackFirstView: true,
		pauseViews: true,
		pauseAnonViews: false,
		slackOn: false,
	},
	{
		pauseSlackFirstView: true,
		pauseViews: false,
		pauseAnonViews: true,
		slackOn: false,
	},
	{
		pauseSlackFirstView: true,
		pauseViews: true,
		pauseAnonViews: true,
		slackOn: false,
	},
];
