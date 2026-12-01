package so.cap.mobile.app

import so.cap.kit.CredentialSnapshot

object Samples {
    val richie = CredentialSnapshot("0f3a5c2e-6b4d-4a7f-9e1c-2d3b4a5c6d7e", "user_richie")

    fun bootstrap(
        activeOrganizationId: String? = "org_cap",
        userName: String = "Richie",
        organizations: List<Pair<String, String>> =
            listOf("org_cap" to "Cap", "org_acme" to "Acme Studio"),
        spaces: List<Pair<String, String>> = listOf("space_design" to "Design"),
    ): String {
        val active = activeOrganizationId?.let { "\"$it\"" }
        val organizationList =
            organizations.joinToString(",") { (id, name) ->
                """{"id":"$id","name":"$name","iconUrl":null,"role":"owner"}"""
            }
        val spaceList =
            spaces.joinToString(",") { (id, name) ->
                """{"id":"$id","name":"$name","iconUrl":null,"kind":"space","privacy":"Public",""" +
                    """"role":"member","canManage":true,"hasPassword":false}"""
            }
        return """{"user":{"id":"user_richie","name":"$userName","lastName":"McIlroy",""" +
            """"email":"richie@cap.so","imageUrl":null,"activeOrganizationId":"org_cap"},""" +
            """"organizations":[$organizationList],"activeOrganizationId":$active,""" +
            """"rootFolders":[],"spaces":[$spaceList]}"""
    }

    fun plan(upgraded: Boolean): String =
        """{"upgraded":$upgraded,"stripeSubscriptionStatus":null}"""
}
