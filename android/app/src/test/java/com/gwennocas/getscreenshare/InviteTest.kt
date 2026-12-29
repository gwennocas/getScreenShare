package com.gwennocas.getscreenshare

import org.junit.Assert.assertEquals
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class InviteTest {
    @Test fun readsDesktopInvite() {
        assertEquals(
            Invite("http://100.64.0.1:8787", "abc", "Sala de jogos"),
            readInvite(" http://100.64.0.1:8787/#sala=Sala+de+jogos&codigo=abc "),
        )
    }

    @Test fun rejectsWhatIsNotAnInvite() {
        assertNull(readInvite("https://exemplo.dev"))
        assertNull(readInvite("ftp://exemplo.dev/#codigo=a"))
        assertNull(readInvite("meu servidor"))
        assertNull(readInvite("http://x/#codigo=%zz"))
    }

    @Test fun roomAndIdentityFollowTheServerRules() {
        assertTrue(ROOM_RE.matches("sala ção-1"))
        assertTrue(!ROOM_RE.matches("a/b"))
        assertTrue(identityFor("Zé <script> com um nome muito muito comprido").length <= 64)
    }
}
